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
    browsers: Vec<String>,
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
    category_of: HashMap<String, String>,
    sections: HashMap<String, Vec<String>>,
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
            category_of: HashMap::new(),
            sections: raw.sections,
            browsers: raw.browsers,
        };
        for (service, entry) in raw.services {
            for app in entry.apps {
                catalog.by_app.insert(app, service.clone());
            }
            for domain in entry.domains {
                catalog.by_domain.insert(domain, service.clone());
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

    /// The sections of a service that platforms may be able to detect.
    pub fn sections_of(&self, service: &str) -> &[String] {
        self.sections.get(service).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn is_browser(&self, app: &str) -> bool {
        self.browsers.iter().any(|browser| browser == app)
    }

    fn service_of_domain(&self, domain: &str) -> Option<&str> {
        let domain = domain.trim_end_matches('.').to_ascii_lowercase();
        let mut rest = domain.as_str();
        loop {
            if let Some(service) = self.by_domain.get(rest) {
                return Some(service.as_str());
            }
            rest = rest.split_once('.')?.1;
        }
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
}
