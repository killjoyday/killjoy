//! The default catalogue: which service an app or domain belongs to, and which
//! category a service belongs to.
//!
//! Devices label their own usage with it before any account mappings apply.
//! The data is one JSON file, `data/catalog.json`, compiled in. An account's
//! own `core/mapping` events add to and override it; the engine handles those.
//!
//! Who maintains the catalogue and how updates reach devices between releases
//! is an open question in the spec.

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::Deserialize;

#[derive(Debug, Deserialize)]
struct Raw {
    version: u32,
    services: HashMap<String, RawService>,
    #[serde(default)]
    sections: HashMap<String, Vec<String>>,
    #[serde(default)]
    section_patterns: HashMap<String, HashMap<String, SectionPattern>>,
    #[serde(default)]
    browsers: Vec<String>,
}

/// URL path patterns and optional CSS selectors for hiding entry points to a
/// section inside a web service.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct SectionPattern {
    /// Path patterns on the service's domains: an exact path such as
    /// `"/shorts"` or a prefix ending in `/*` such as `"/shorts/*"`.
    #[serde(default)]
    pub paths: Vec<String>,
    /// CSS selectors matching entry points to this section, used by
    /// `hide_section` in the browser extension.
    #[serde(default)]
    pub hide_selectors: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct RawService {
    category: String,
    #[serde(default)]
    apps: Vec<String>,
    #[serde(default)]
    domains: Vec<String>,
}

/// What the catalogue knows about one activity.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Labels {
    pub service: Option<String>,
    pub category: Option<String>,
}

#[derive(Debug)]
pub struct Catalog {
    version: u32,
    by_app: HashMap<String, String>,
    by_domain: HashMap<String, String>,
    domains_by_service: HashMap<String, Vec<String>>,
    category_of: HashMap<String, String>,
    sections: HashMap<String, Vec<String>>,
    section_patterns: HashMap<String, HashMap<String, SectionPattern>>,
    browsers: Vec<String>,
}

impl Catalog {
    /// The catalogue compiled into this build.
    pub fn builtin() -> &'static Catalog {
        static CATALOG: OnceLock<Catalog> = OnceLock::new();
        CATALOG.get_or_init(|| {
            Catalog::from_json(include_str!("../data/catalog.json"))
                .expect("the built-in catalogue is checked by this crate's tests")
        })
    }

    pub fn from_json(json: &str) -> Result<Catalog, serde_json::Error> {
        let raw: Raw = serde_json::from_str(json)?;
        let mut catalog = Catalog {
            version: raw.version,
            by_app: HashMap::new(),
            by_domain: HashMap::new(),
            domains_by_service: HashMap::new(),
            category_of: HashMap::new(),
            sections: raw.sections,
            section_patterns: raw.section_patterns,
            browsers: raw.browsers,
        };
        for (service, entry) in raw.services {
            for app in entry.apps {
                catalog.by_app.insert(app, service.clone());
            }
            let mut domains = entry.domains;
            domains.sort();
            domains.dedup();
            for domain in &domains {
                catalog.by_domain.insert(domain.clone(), service.clone());
            }
            if !domains.is_empty() {
                catalog.domains_by_service.insert(service.clone(), domains);
            }
            catalog.category_of.insert(service, entry.category);
        }
        Ok(catalog)
    }

    pub fn version(&self) -> u32 {
        self.version
    }

    /// Labels for an activity. A domain, when known, wins over the app, because
    /// the app is then a browser. A domain matches its own entry or that of any
    /// parent domain.
    pub fn labels(&self, app: Option<&str>, domain: Option<&str>) -> Labels {
        let service = domain
            .and_then(|domain| self.service_of_domain(domain))
            .or_else(|| app.and_then(|app| self.by_app.get(app)).map(String::as_str));
        Labels {
            service: service.map(str::to_owned),
            category: service
                .and_then(|service| self.category_of.get(service))
                .cloned(),
        }
    }

    pub fn category_of_service(&self, service: &str) -> Option<&str> {
        self.category_of.get(service).map(String::as_str)
    }

    /// Domains belonging to `service` in the catalogue.
    pub fn domains_of(&self, service: &str) -> &[String] {
        self.domains_by_service
            .get(service)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Domains belonging to any service in `category` or in a category
    /// under it (`social/messaging` is under `social`) in the catalogue.
    pub fn domains_of_category(&self, category: &str) -> Vec<&str> {
        let covers = |cat: &str| {
            cat.strip_prefix(category)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        };
        let mut domains: Vec<&str> = self
            .category_of
            .iter()
            .filter(|(_, cat)| covers(cat))
            .flat_map(|(service, _)| self.domains_of(service).iter().map(String::as_str))
            .collect();
        domains.sort_unstable();
        domains.dedup();
        domains
    }

    /// The sections of a service that platforms may be able to detect.
    pub fn sections_of(&self, service: &str) -> &[String] {
        self.sections.get(service).map(Vec::as_slice).unwrap_or(&[])
    }

    /// URL path patterns and CSS hide selectors for a service section, if any.
    pub fn section_pattern(&self, service: &str, section: &str) -> Option<&SectionPattern> {
        self.section_patterns
            .get(service)
            .and_then(|sections| sections.get(section))
    }

    pub fn is_browser(&self, app: &str) -> bool {
        self.browsers.iter().any(|browser| browser == app)
    }

    fn service_of_domain(&self, domain: &str) -> Option<&str> {
        self.domain_entry(domain).map(|(_, service)| service)
    }

    /// The catalogue's entry a domain falls under (itself or its nearest
    /// parent with an entry) and that entry's service.
    pub fn domain_entry(&self, domain: &str) -> Option<(&str, &str)> {
        let domain = domain.trim_end_matches('.').to_ascii_lowercase();
        let mut rest = domain.as_str();
        loop {
            if let Some((entry, service)) = self.by_domain.get_key_value(rest) {
                return Some((entry.as_str(), service.as_str()));
            }
            rest = rest.split_once('.')?.1;
        }
    }

    /// The service the catalogue gives an app id.
    pub fn service_of_app(&self, app: &str) -> Option<&str> {
        self.by_app.get(app).map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_catalogue_loads() {
        let catalog = Catalog::builtin();
        assert_eq!(catalog.version(), 1);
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
    }

    #[test]
    fn labels_by_app() {
        let labels = Catalog::builtin().labels(Some("com.google.android.youtube"), None);
        assert_eq!(labels.service.as_deref(), Some("youtube"));
        assert_eq!(labels.category.as_deref(), Some("video"));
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
    fn unknown_activity_has_no_labels() {
        assert_eq!(
            Catalog::builtin().labels(Some("org.example.unknown"), None),
            Labels::default()
        );
    }

    #[test]
    fn no_app_or_domain_is_listed_under_two_services() {
        let raw: Raw = serde_json::from_str(include_str!("../data/catalog.json")).unwrap();
        let mut seen = HashMap::new();
        for (service, entry) in &raw.services {
            for key in entry.apps.iter().chain(&entry.domains) {
                if let Some(other) = seen.insert(key.clone(), service.clone()) {
                    panic!("{key} is listed under both {other} and {service}");
                }
            }
        }
    }

    #[test]
    fn section_patterns_match_declared_services_and_sections() {
        let raw: Raw = serde_json::from_str(include_str!("../data/catalog.json")).unwrap();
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
}
