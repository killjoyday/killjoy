//! Service and category labels for an activity: the catalogue, overridden by
//! the account's `core/mapping` events.
//!
//! These labels go on usage events and into usage summaries. Rule matching
//! doesn't depend on them: the engine resolves mappings itself, on each
//! block's own terms. Here the latest mapping simply wins.

use std::collections::BTreeMap;

use mast_catalog::Catalog;
use mast_model::{EventId, Label, Mapping, MappingOp, Matcher, TimeMs};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Labels {
    pub service: Option<String>,
    pub category: Option<String>,
}

#[derive(Debug)]
pub(crate) struct Labeler {
    catalog: &'static Catalog,
    /// Mappings by (received or time, event id), oldest first.
    mappings: BTreeMap<(TimeMs, EventId), Mapping>,
}

impl Labeler {
    pub fn new(catalog: &'static Catalog) -> Self {
        Self {
            catalog,
            mappings: BTreeMap::new(),
        }
    }

    pub fn clear(&mut self) {
        self.mappings.clear();
    }

    /// Notes a mapping. `order` is its `received` time, or its own time
    /// while unsent.
    pub fn add(&mut self, order: TimeMs, id: EventId, mapping: Mapping) {
        self.mappings.retain(|(_, known), _| *known != id);
        self.mappings.insert((order, id), mapping);
    }

    /// For each label any of `members` was mapped to, whether the latest such
    /// mapping added it, newest first.
    fn decided(
        &self,
        members: &[Matcher],
        want: fn(&Label) -> Option<&str>,
    ) -> Vec<(String, bool)> {
        let mut latest: BTreeMap<String, (TimeMs, bool)> = BTreeMap::new();
        for ((order, _), mapping) in &self.mappings {
            let Some(label) = want(&mapping.label) else {
                continue;
            };
            if members.contains(&mapping.member) {
                latest.insert(label.to_owned(), (*order, mapping.op == MappingOp::Add));
            }
        }
        let mut out: Vec<_> = latest.into_iter().collect();
        out.sort_by(|a, b| b.1 .0.cmp(&a.1 .0));
        out.into_iter()
            .map(|(label, (_, add))| (label, add))
            .collect()
    }

    pub fn labels(&self, app: Option<&str>, domain: Option<&str>) -> Labels {
        let catalog = self.catalog.labels(app, domain);
        let mut members: Vec<Matcher> = Vec::new();
        if let Some(app) = app {
            members.push(Matcher::App(app.to_owned()));
        }
        if let Some(domain) = domain {
            let domain = domain.trim_end_matches('.').to_ascii_lowercase();
            let mut rest = domain.as_str();
            loop {
                members.push(Matcher::Domain(rest.to_owned()));
                match rest.split_once('.') {
                    Some((_, parent)) if parent.contains('.') => rest = parent,
                    _ => break,
                }
            }
        }

        let services = self.decided(&members, |label| match label {
            Label::Service(s) => Some(s),
            Label::Category(_) => None,
        });
        let service = services
            .iter()
            .find(|(_, add)| *add)
            .map(|(s, _)| s.clone())
            .or_else(|| {
                catalog
                    .service
                    .filter(|s| !services.iter().any(|(label, add)| label == s && !add))
            });

        if let Some(service) = &service {
            members.push(Matcher::Service(service.clone()));
        }
        let categories = self.decided(&members, |label| match label {
            Label::Category(c) => Some(c),
            Label::Service(_) => None,
        });
        let fallback = service
            .as_deref()
            .and_then(|s| self.catalog.category_of_service(s))
            .map(str::to_owned)
            .or(catalog.category);
        let category = categories
            .iter()
            .find(|(_, add)| *add)
            .map(|(c, _)| c.clone())
            .or_else(|| {
                fallback.filter(|c| !categories.iter().any(|(label, add)| label == c && !add))
            });
        Labels { service, category }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u32) -> EventId {
        EventId::new_unchecked(format!("01J{n:023}"))
    }

    #[test]
    fn mappings_override_the_catalogue() {
        let mut labeler = Labeler::new(Catalog::builtin());
        let youtube = labeler.labels(Some("com.google.android.youtube"), None);
        assert_eq!(youtube.service.as_deref(), Some("youtube"));
        assert_eq!(youtube.category.as_deref(), Some("video"));

        labeler.add(
            TimeMs(1),
            id(1),
            Mapping {
                op: MappingOp::Add,
                member: Matcher::App("org.example.game".into()),
                label: Label::Category("games".into()),
            },
        );
        let game = labeler.labels(Some("org.example.game"), None);
        assert_eq!(game.category.as_deref(), Some("games"));

        labeler.add(
            TimeMs(2),
            id(2),
            Mapping {
                op: MappingOp::Remove,
                member: Matcher::Service("youtube".into()),
                label: Label::Category("video".into()),
            },
        );
        let youtube = labeler.labels(Some("com.google.android.youtube"), None);
        assert_eq!(youtube.category, None);

        labeler.add(
            TimeMs(3),
            id(3),
            Mapping {
                op: MappingOp::Add,
                member: Matcher::Domain("example.org".into()),
                label: Label::Service("example".into()),
            },
        );
        let site = labeler.labels(Some("firefox"), Some("www.example.org"));
        assert_eq!(site.service.as_deref(), Some("example"));
    }
}
