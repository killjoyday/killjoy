//! Which site a browser is showing, from the text in its address bar.
//!
//! A phone has no browser extension to say which site is open, so the app
//! reads the address bar and hands the text here. The core records a site
//! the way the extension does (`extension/src/url.ts`), so a phone and a
//! desktop count the same site as one thing and one rule covers both.

use killjoy_catalog::Catalog;
use url::{Host, Url};

/// A site the catalogue knows, for suggesting as someone types.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SiteView {
    pub domain: String,
    /// The service it belongs to, as people see it: `YouTube`.
    pub name: String,
}

/// The site an address names, as the core records it: the registrable
/// domain (`bbc.co.uk` for `www.bbc.co.uk/news`), or a host under it that
/// the catalogue lists as a service of its own (`mail.google.com`).
///
/// `None` for anything that isn't a public web address: a browser's own
/// pages (`about:blank`, `chrome://newtab`), an address by number, a name
/// with no known ending (`localhost`, `router.lan`), search words, and the
/// hint a browser shows in an empty bar.
#[uniffi::export]
pub fn site_of(address: String) -> Option<String> {
    site(&address)
}

/// The site a browser's address bar shows, given what the bar says. A
/// browser may follow the address with words about it, which the bar's
/// text carries for a screen reader (Chrome: `example.com. Connection is
/// not secure`), so this reads what comes before the first space as
/// [`site_of`] would.
#[uniffi::export]
pub fn site_shown(bar: String) -> Option<String> {
    site(bar.split_whitespace().next()?)
}

/// The sites the catalogue lists, by domain.
#[uniffi::export]
pub fn catalog_sites() -> Vec<SiteView> {
    let catalog = Catalog::builtin();
    let mut sites: Vec<SiteView> = catalog
        .services()
        .flat_map(|service| {
            let name = catalog.service_name(service).unwrap_or(service);
            catalog
                .domains_of(service)
                .iter()
                .map(move |domain| SiteView {
                    domain: domain.clone(),
                    name: name.to_owned(),
                })
        })
        .collect();
    sites.sort_by(|a, b| a.domain.cmp(&b.domain));
    sites
}

pub(crate) fn site(address: &str) -> Option<String> {
    let address = address.trim();
    if address.is_empty() || address.chars().any(char::is_whitespace) {
        return None;
    }
    // A browser shows an address without `https://`. Something before `://`
    // is a scheme only if it could be one: `a.com/go?to=https://b.com` has
    // none.
    let scheme = address
        .split_once("://")
        .map(|(scheme, _)| scheme)
        .filter(|scheme| {
            !scheme.is_empty()
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        });
    let url = match scheme {
        Some(scheme) if scheme.eq_ignore_ascii_case("http") => Url::parse(address),
        Some(scheme) if scheme.eq_ignore_ascii_case("https") => Url::parse(address),
        Some(_) => return None,
        None => Url::parse(&format!("https://{address}")),
    }
    .ok()?;
    // Parsing has made the name lower case and written any other alphabet
    // in its ASCII form, as the extension reports it.
    let Host::Domain(host) = url.host()? else {
        return None;
    };
    let host = host.trim_end_matches('.');
    let registrable = psl::domain(host.as_bytes())?;
    if !registrable.suffix().is_known() {
        return None;
    }
    let registrable = std::str::from_utf8(registrable.as_bytes()).ok()?;
    // A host the catalogue lists under the registrable domain keeps its
    // name: Gmail is `mail.google.com`, not all of `google.com`.
    let listed = Catalog::builtin()
        .domain_entry(host)
        .map(|(entry, _)| entry)
        .filter(|entry| entry.len() > registrable.len());
    Some(listed.unwrap_or(registrable).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(address: &str) -> Option<String> {
        site(address)
    }

    #[test]
    fn reads_an_address_bar_as_the_extension_reads_a_url() {
        for (address, expected) in [
            ("reddit.com", "reddit.com"),
            ("www.bbc.co.uk/news/world", "bbc.co.uk"),
            ("m.youtube.com/watch?v=abc", "youtube.com"),
            ("https://en.m.wikipedia.org/wiki/Killjoy", "wikipedia.org"),
            ("HTTP://Example.COM:8080/a", "example.com"),
            ("example.com/go?to=https://other.org/", "example.com"),
            ("someone.github.io/project", "someone.github.io"),
            ("bücher.de", "xn--bcher-kva.de"),
            ("example.com.", "example.com"),
        ] {
            assert_eq!(of(address).as_deref(), Some(expected), "{address}");
        }
    }

    #[test]
    fn keeps_a_host_the_catalogue_lists_on_its_own() {
        // Hacker News is a service of its own, not all of ycombinator.com.
        assert_eq!(
            of("news.ycombinator.com/item?id=1").as_deref(),
            Some("news.ycombinator.com")
        );
        assert_eq!(
            of("www.ycombinator.com/companies").as_deref(),
            Some("ycombinator.com")
        );
        assert_eq!(
            of("open.spotify.com/album/1").as_deref(),
            Some("open.spotify.com")
        );
    }

    #[test]
    fn says_nothing_for_what_is_not_a_public_site() {
        for address in [
            "",
            "   ",
            "about:blank",
            "chrome://newtab",
            "chrome-native://newtab/",
            "view-source:https://example.com",
            "file:///sdcard/page.html",
            "192.168.1.1/admin",
            "[::1]:8080",
            "localhost:3000",
            "router.lan",
            "node.js",
            "weather",
            "Search or type URL",
            "how tall is a killjoy",
        ] {
            assert_eq!(of(address), None, "{address:?}");
        }
    }

    #[test]
    fn reads_an_address_bar_that_says_more_than_the_address() {
        let shown = |bar: &str| site_shown(bar.into());
        assert_eq!(
            shown("en.m.wikipedia.org/wiki/Sail. Connection is not secure").as_deref(),
            Some("wikipedia.org")
        );
        assert_eq!(
            shown("example.com. Connection is not secure").as_deref(),
            Some("example.com")
        );
        assert_eq!(
            shown("en.wikipedia.org/wiki/Sail").as_deref(),
            Some("wikipedia.org")
        );
        // Firefox describes its bar with the address and then a hint.
        assert_eq!(
            shown(" en.wikipedia.org/wiki/Sail. Search or enter address").as_deref(),
            Some("wikipedia.org")
        );
        assert_eq!(shown("Search or enter address"), None);
        assert_eq!(shown("about:blank. Connection is not secure"), None);
        assert_eq!(shown("Search or type URL"), None);
        assert_eq!(shown(""), None);
    }

    #[test]
    fn lists_the_catalogue_sites_for_suggestions() {
        let sites = catalog_sites();
        let youtube = sites
            .iter()
            .find(|site| site.domain == "youtube.com")
            .expect("youtube.com is listed");
        assert_eq!(youtube.name, "YouTube");
        assert!(sites
            .windows(2)
            .all(|pair| pair[0].domain <= pair[1].domain));
    }
}
