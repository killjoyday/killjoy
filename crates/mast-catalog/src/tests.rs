use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::*;

const JSON: &str = include_str!("../data/catalog.json");
const SOURCES: &str = include_str!("../data/sources.json");
const V1: &str = include_str!("../testdata/catalog-v1.json");
const DOCS: &str = include_str!("../../../docs/catalogue.md");

/// Domains that sit under another service's domain on purpose: the nearer
/// entry wins, so `music.amazon.com` is Amazon Music while the rest of
/// `amazon.com` is Amazon. Any other domain under another service's domain
/// is a mistake (it would quietly take part of a site from one service and
/// give it to another), so the test below fails on it.
const NESTED_DOMAINS: &[(&str, &str)] = &[
    ("music.amazon.com", "amazon.com"),
    ("read.amazon.com", "amazon.com"),
    ("iview.abc.net.au", "abc.net.au"),
    ("outlook.office.com", "office.com"),
    ("to-do.office.com", "office.com"),
];

/// The most the embedded catalogue may weigh. It is compiled into every
/// binary and into the WebAssembly core, so growth should be a choice.
const MAX_EMBEDDED_BYTES: usize = 160 * 1024;

fn raw() -> Raw {
    serde_json::from_str(JSON).unwrap()
}

#[test]
fn builtin_catalogue_loads() {
    let catalog = Catalog::builtin();
    assert_eq!(catalog.version(), 2);
    assert!(catalog.category_of_service("youtube").is_some());
    assert!(catalog
        .domains_of("youtube")
        .iter()
        .any(|d| d == "youtube.com"));
    assert!(catalog.domains_of("unknown-service").is_empty());
    assert!(catalog
        .domains_of_category("video")
        .contains(&"youtube.com"));
    // A category takes in the categories under it, and nothing that
    // only shares its first letters.
    assert!(catalog
        .domains_of_category("social")
        .contains(&"discord.com"));
    assert!(catalog
        .domains_of_category("social/messaging")
        .contains(&"discord.com"));
    assert!(catalog.domains_of_category("soc").is_empty());
    assert_eq!(catalog.service_name("youtube"), Some("YouTube"));
    assert_eq!(
        catalog.category("games/launchers").map(|c| c.name.as_str()),
        Some("Launchers and stores")
    );
}

#[test]
fn labels_by_app() {
    let labels = Catalog::builtin().labels(Some("com.google.android.youtube"), None);
    assert_eq!(labels.service.as_deref(), Some("youtube"));
    assert_eq!(labels.category.as_deref(), Some("video"));
}

#[test]
fn labels_by_app_on_each_platform() {
    let catalog = Catalog::builtin();
    for app in [
        "com.spotify.music",
        "com.spotify.Client",
        "spotify",
        "SpotifyAB.SpotifyMusic_zpdnekdrzrea0",
    ] {
        assert_eq!(catalog.service_of_app(app), Some("spotify"), "{app}");
    }
    // A packaged app's model id matches its family's entry.
    assert_eq!(
        catalog.service_of_app("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"),
        Some("spotify")
    );
    assert_eq!(
        catalog.service_of_app("Unknown.App_0000000000000!App"),
        None
    );
}

#[test]
fn domain_wins_over_browser_app_and_matches_subdomains() {
    let catalog = Catalog::builtin();
    let labels = catalog.labels(Some("org.mozilla.firefox"), Some("m.youtube.com"));
    assert_eq!(labels.service.as_deref(), Some("youtube"));
    assert_eq!(
        catalog
            .labels(None, Some("WWW.Instagram.com."))
            .service
            .as_deref(),
        Some("instagram")
    );
    assert_eq!(catalog.labels(None, Some("notyoutube.com")).service, None);
    assert!(catalog.is_browser("org.mozilla.firefox"));
}

#[test]
fn the_nearest_domain_entry_wins() {
    let catalog = Catalog::builtin();
    assert_eq!(
        catalog
            .labels(None, Some("music.amazon.com"))
            .service
            .as_deref(),
        Some("amazon_music")
    );
    assert_eq!(
        catalog
            .labels(None, Some("www.amazon.com"))
            .service
            .as_deref(),
        Some("amazon")
    );
}

#[test]
fn unknown_activity_has_no_labels() {
    assert_eq!(
        Catalog::builtin().labels(Some("org.example.unknown"), None),
        Labels::default()
    );
}

#[test]
fn a_version_1_file_still_loads() {
    let catalog = Catalog::from_json(V1).unwrap();
    assert_eq!(catalog.version(), 1);
    assert_eq!(catalog.service_of_app("Spotify"), Some("spotify"));
    assert_eq!(catalog.categories().count(), 0);
    assert_eq!(catalog.service_name("spotify"), None);
}

/// Everything version 1 said still holds: each app and domain is the same
/// service, each service's category is its old one or under it, and its
/// sections and browsers are still there. So a rule written against the
/// old catalogue matches everything it matched before.
#[test]
fn version_1_still_holds() {
    let old = Catalog::from_json(V1).unwrap();
    let old_raw: Raw = serde_json::from_str(V1).unwrap();
    let new = Catalog::builtin();
    for (service, entry) in &old_raw.services {
        let old_category = old.category_of_service(service).unwrap();
        let category = new
            .category_of_service(service)
            .unwrap_or_else(|| panic!("{service} is gone"));
        assert!(
            covers(old_category, category),
            "{service} moved from {old_category} to {category}"
        );
        for app in entry.app_ids() {
            assert_eq!(new.service_of_app(app), Some(service.as_str()), "{app}");
        }
        for domain in &entry.domains {
            assert_eq!(
                new.labels(None, Some(domain)).service.as_deref(),
                Some(service.as_str()),
                "{domain}"
            );
        }
        for section in old.sections_of(service) {
            assert!(
                new.sections_of(service).contains(section),
                "{service}/{section}"
            );
        }
    }
    for browser in &old_raw.browsers {
        assert!(new.is_browser(browser), "{browser}");
    }
}

fn covers(parent: &str, category: &str) -> bool {
    category
        .strip_prefix(parent)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

#[test]
fn no_app_or_domain_is_listed_under_two_services() {
    let raw = raw();
    let mut seen = HashMap::new();
    for (service, entry) in &raw.services {
        let ids: BTreeSet<&String> = entry.app_ids().chain(&entry.domains).collect();
        for key in ids {
            if let Some(other) = seen.insert(key.clone(), service.clone()) {
                panic!("{key} is listed under both {other} and {service}");
            }
        }
    }
    for browser in &raw.browsers {
        assert!(
            !seen.contains_key(browser),
            "{browser} is a browser and a service"
        );
    }
}

#[test]
fn no_domain_sits_under_another_services_domain_unless_listed() {
    let raw = raw();
    let mut owner = HashMap::new();
    for (service, entry) in &raw.services {
        for domain in &entry.domains {
            owner.insert(domain.as_str(), service.as_str());
        }
    }
    let mut found = BTreeSet::new();
    for (&domain, &service) in &owner {
        let mut rest = domain;
        while let Some((_, parent)) = rest.split_once('.') {
            if let Some(&other) = owner.get(parent) {
                if other != service {
                    found.insert((domain, parent));
                }
            }
            rest = parent;
        }
    }
    let listed: BTreeSet<(&str, &str)> = NESTED_DOMAINS.iter().copied().collect();
    assert_eq!(found, listed, "nested domains differ from NESTED_DOMAINS");
}

#[test]
fn every_category_is_in_the_tree() {
    let raw = raw();
    for (path, category) in &raw.categories {
        assert!(
            path.split('/').all(|part| !part.is_empty()
                && part.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')),
            "category path {path:?}"
        );
        if let Some((parent, _)) = path.rsplit_once('/') {
            assert!(
                raw.categories.contains_key(parent),
                "{path} has no parent in the tree"
            );
        }
        assert!(
            !category.name.is_empty() && !category.about.is_empty(),
            "{path}"
        );
    }
    for (service, entry) in &raw.services {
        assert!(
            raw.categories.contains_key(&entry.category),
            "{service} is in {}, which is not in the tree",
            entry.category
        );
    }
}

#[test]
fn every_service_has_a_name_and_something_to_match() {
    for (service, entry) in &raw().services {
        assert!(
            !service.is_empty()
                && service
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
            "service id {service:?}"
        );
        assert!(
            entry.name.as_deref().is_some_and(|n| !n.is_empty()),
            "{service} has no name"
        );
        assert!(
            entry.app_ids().next().is_some() || !entry.domains.is_empty(),
            "{service} matches nothing"
        );
        assert!(
            entry.apps.is_empty(),
            "{service} uses the version 1 `apps` list"
        );
    }
}

#[test]
fn android_ids_are_package_names() {
    // At least two dot-separated parts, each starting with a letter and
    // made of letters, digits and underscores.
    let part = |p: &str| {
        p.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    let mut ids: Vec<&String> = Vec::new();
    let raw = raw();
    for entry in raw.services.values() {
        ids.extend(&entry.android);
    }
    ids.extend(
        raw.browsers
            .iter()
            .filter(|b| b.contains('.') && !b.contains('-')),
    );
    for id in ids {
        let parts: Vec<&str> = id.split('.').collect();
        assert!(
            parts.len() >= 2 && parts.iter().all(|p| part(p)),
            "{id} is not a package name"
        );
    }
}

#[test]
fn windows_ids_are_lower_case_executables_or_package_families() {
    for (service, entry) in &raw().services {
        for id in &entry.windows {
            let family = id.rsplit_once('_').is_some_and(|(name, publisher)| {
                !name.is_empty()
                    && publisher.len() == 13
                    && publisher
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            });
            let exe =
                *id == id.to_lowercase() && !id.ends_with(".exe") && !id.contains(['\\', '/', '!']);
            assert!(family || exe, "{service}: {id}");
        }
    }
}

#[test]
fn domains_are_plain_lower_case_hosts() {
    for (service, entry) in &raw().services {
        for domain in &entry.domains {
            let labels: Vec<&str> = domain.split('.').collect();
            assert!(
                labels.len() >= 2
                    && labels.iter().all(|l| {
                        !l.is_empty()
                            && !l.starts_with('-')
                            && !l.ends_with('-')
                            && l.bytes()
                                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                    })
                    && !domain.starts_with("www."),
                "{service}: {domain:?} is not a plain lower-case domain"
            );
        }
    }
}

#[test]
fn section_patterns_match_declared_services_and_sections() {
    let raw = raw();
    for (service, sections) in &raw.sections {
        assert!(
            raw.services.contains_key(service),
            "sections of unknown service {service}"
        );
        assert!(!sections.is_empty(), "{service} lists no sections");
    }
    for (service, patterns) in &raw.section_patterns {
        assert!(
            raw.services.contains_key(service),
            "section_patterns references unknown service {service}"
        );
        let declared = raw
            .sections
            .get(service)
            .unwrap_or_else(|| panic!("service {service} has patterns but no sections list"));
        for (section, pattern) in patterns {
            assert!(
                declared.contains(section),
                "section_patterns references undeclared section {service}/{section}"
            );
            assert!(
                !pattern.paths.is_empty(),
                "section_patterns {service}/{section} has no paths"
            );
            for path in &pattern.paths {
                assert!(
                    path.starts_with('/'),
                    "section pattern path {path:?} for {service}/{section} must start with '/'"
                );
            }
        }
    }
    let catalog = Catalog::builtin();
    let shorts = catalog
        .section_pattern("youtube", "shorts")
        .expect("youtube/shorts pattern");
    assert!(shorts.paths.iter().any(|p| p == "/shorts/*"));
    assert!(!shorts.hide_selectors.is_empty());
}

/// `data/sources.json` says where each identifier came from. It must name
/// exactly the identifiers the catalogue has, so adding one without saying
/// where it came from, or removing one and leaving its source, fails here.
#[test]
fn every_identifier_has_a_source() {
    #[derive(Deserialize)]
    struct Sources {
        services: BTreeMap<String, BTreeMap<String, BTreeMap<String, serde_json::Value>>>,
        browsers: BTreeMap<String, serde_json::Value>,
    }
    let sources: Sources = serde_json::from_str(SOURCES).unwrap();
    let raw = raw();
    let mut want = BTreeSet::new();
    for (service, entry) in &raw.services {
        for (kind, ids) in [
            ("android", &entry.android),
            ("linux", &entry.linux),
            ("windows", &entry.windows),
            ("domains", &entry.domains),
        ] {
            for id in ids {
                want.insert(format!("{service} {kind} {id}"));
            }
        }
    }
    let mut have = BTreeSet::new();
    for (service, kinds) in &sources.services {
        for (kind, ids) in kinds {
            for id in ids.keys() {
                have.insert(format!("{service} {kind} {id}"));
            }
        }
    }
    let missing: Vec<_> = want.difference(&have).collect();
    let stale: Vec<_> = have.difference(&want).collect();
    assert!(
        missing.is_empty(),
        "identifiers with no source: {missing:?}"
    );
    assert!(
        stale.is_empty(),
        "sources for identifiers not in the catalogue: {stale:?}"
    );
    let browsers: BTreeSet<&String> = raw.browsers.iter().collect();
    let sourced: BTreeSet<&String> = sources.browsers.keys().collect();
    assert_eq!(browsers, sourced, "browsers and their sources differ");
}

/// `docs/catalogue.md` lists the tree; keep it in step with the data.
#[test]
fn the_docs_list_every_category() {
    for (path, category) in raw().categories {
        let row = format!("| `{path}` | {} |", category.name);
        assert!(
            DOCS.contains(&row),
            "docs/catalogue.md has no row starting {row:?}"
        );
    }
}

#[test]
fn the_embedded_catalogue_stays_small() {
    assert!(
        JSON.len() <= MAX_EMBEDDED_BYTES,
        "catalog.json is {} bytes, over the {MAX_EMBEDDED_BYTES} allowed; raise the limit only on purpose",
        JSON.len()
    );
}
