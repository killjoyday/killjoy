//! The default catalogue: which service an app or domain belongs to, and which
//! category a service belongs to.
//!
//! Devices label their own usage with it before any account mappings apply.
//! The data is one JSON file, `data/catalog.json`, compiled in; `docs/catalogue.md`
//! describes it, its category tree and how to add to it. An account's own
//! `core/mapping` events add to and override it; the engine handles those.
//!
//! Where each identifier in the file came from is recorded beside it in
//! `data/sources.json`, which is not compiled in.
//!
//! Who maintains the catalogue and how updates reach devices between releases
//! is an open question in the spec.

use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

use serde::Deserialize;

#[derive(Debug, Deserialize)]
struct Raw {
    version: u32,
    /// The category tree. Version 1 files have none.
    #[serde(default)]
    categories: BTreeMap<String, Category>,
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
    name: Option<String>,
    /// Identifiers from any platform in one list, as version 1 files have
    /// them. Read the same way as the per-platform lists.
    #[serde(default)]
    apps: Vec<String>,
    /// Android package names.
    #[serde(default)]
    android: Vec<String>,
    /// Linux app ids as `killjoy-linux` reports them: desktop file ids, Flatpak
    /// ids, Snap names and, where no desktop file names the window, its class.
    #[serde(default)]
    linux: Vec<String>,
    /// Windows app ids as `killjoy-windows` reports them: an executable's name
    /// in lower case without `.exe`, or a packaged app's family name (the part
    /// of its model id before `!`).
    #[serde(default)]
    windows: Vec<String>,
    #[serde(default)]
    domains: Vec<String>,
}

impl RawService {
    fn app_ids(&self) -> impl Iterator<Item = &String> {
        self.apps
            .iter()
            .chain(&self.android)
            .chain(&self.linux)
            .chain(&self.windows)
    }
}

/// A category in the catalogue's tree. Paths nest with `/`: a rule on
/// `games` covers `games/launchers`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Category {
    /// What people see, such as `Launchers and stores`.
    pub name: String,
    /// One line on what belongs in it.
    pub about: String,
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
    name_of: HashMap<String, String>,
    categories: BTreeMap<String, Category>,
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
            name_of: HashMap::new(),
            categories: raw.categories,
            sections: raw.sections,
            section_patterns: raw.section_patterns,
            browsers: raw.browsers,
        };
        for (service, entry) in raw.services {
            for app in entry.app_ids() {
                catalog.by_app.insert(app.clone(), service.clone());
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
            if let Some(name) = entry.name {
                catalog.name_of.insert(service.clone(), name);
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
            .or_else(|| app.and_then(|app| self.service_of_app(app)));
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

    /// The name people see for a service, such as `YouTube`.
    pub fn service_name(&self, service: &str) -> Option<&str> {
        self.name_of.get(service).map(String::as_str)
    }

    /// Every service in the catalogue, in no particular order.
    pub fn services(&self) -> impl Iterator<Item = &str> {
        self.category_of.keys().map(String::as_str)
    }

    /// The category tree, by path: `games` comes just before
    /// `games/launchers`.
    pub fn categories(&self) -> impl Iterator<Item = (&str, &Category)> {
        self.categories
            .iter()
            .map(|(path, category)| (path.as_str(), category))
    }

    /// A category in the tree, by its path.
    pub fn category(&self, path: &str) -> Option<&Category> {
        self.categories.get(path)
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

    /// The service the catalogue gives an app id. A Windows packaged app's
    /// model id (`SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify`) also matches
    /// an entry for its package family, the part before `!`, which is what
    /// the catalogue lists.
    pub fn service_of_app(&self, app: &str) -> Option<&str> {
        self.by_app
            .get(app)
            .or_else(|| {
                app.split_once('!')
                    .and_then(|(family, _)| self.by_app.get(family))
            })
            .map(String::as_str)
    }
}

#[cfg(test)]
mod tests;
