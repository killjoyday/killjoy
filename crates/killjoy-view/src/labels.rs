//! Service and category labels for an activity, from the catalogue and the
//! account's `core/mapping` events.
//!
//! Every source that names an activity is a candidate: the catalogue's app,
//! domain and service entries, and each mapping whose member identifies the
//! activity (its app, its domain or a parent domain, its service, or a
//! section of its service). The most specific candidate wins
//! ([`Matcher::specificity`]); at equal specificity a person's mapping beats
//! the catalogue, and a later mapping (by `received`, then event id) beats
//! an earlier one. A removal takes its label, and the labels under it, out of
//! the running for the less specific candidates after it.
//!
//! Two uses, kept apart on purpose:
//!
//! - [`Labeler::own`] is the catalogue alone. It goes on recorded events and
//!   on the activities the engine decides about. The engine applies mappings
//!   itself, on each rule's terms, so a mapping that loosens things must not
//!   reach it through the activity's own label.
//! - [`Labeler::labels`] adds the person's mappings, for what people see:
//!   summaries, totals and the dashboard.

use std::collections::{BTreeMap, HashMap};

use killjoy_catalog::Catalog;
use killjoy_model::{category_covers, EventId, Label, Mapping, MappingOp, Matcher, TimeMs};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Labels {
    pub service: Option<String>,
    pub category: Option<String>,
}

#[derive(Debug)]
pub struct Labeler {
    catalog: &'static Catalog,
    /// Mappings by (received or time, event id), oldest first.
    mappings: BTreeMap<(TimeMs, EventId), Mapping>,
}

/// One source naming a label for the activity.
struct Candidate<'a> {
    specificity: (u8, usize),
    /// A person's mapping outranks the catalogue at equal specificity.
    person: bool,
    order: Option<&'a (TimeMs, EventId)>,
    add: bool,
    label: &'a str,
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

    /// Whether a site could be under `label`, for deciding whether a block
    /// on it can be reached through a browser. It could if the catalogue
    /// gives the service a domain (for a category, any service under it),
    /// if the catalogue doesn't know the label (fail closed), or if a
    /// mapping adds a domain, a section or a service to it or to a label
    /// under it. A mapping that adds only apps doesn't bring a site.
    pub fn may_name_a_site(&self, label: &Label) -> bool {
        let catalogue = match label {
            Label::Service(service) => {
                self.catalog.category_of_service(service).is_none()
                    || !self.catalog.domains_of(service).is_empty()
            }
            Label::Category(category) => {
                self.catalog.category(category).is_none()
                    || !self.catalog.domains_of_category(category).is_empty()
            }
        };
        catalogue
            || self.mappings.values().any(|m| {
                let under = match (label, &m.label) {
                    (Label::Service(a), Label::Service(b)) => a == b,
                    (Label::Category(a), Label::Category(b)) => category_covers(a, b),
                    _ => false,
                };
                under && m.op == MappingOp::Add && !matches!(m.member, Matcher::App(_))
            })
    }

    /// The categories the account's mappings add things to that the
    /// catalogue doesn't have, such as `reading` from "put this app under
    /// reading", so a screen that offers categories can offer them too.
    pub fn mapped_categories(&self) -> Vec<String> {
        let mut found: Vec<String> = self
            .mappings
            .values()
            .filter(|m| m.op == MappingOp::Add)
            .filter_map(|m| match &m.label {
                Label::Category(c) if self.catalog.category(c).is_none() => Some(c.clone()),
                _ => None,
            })
            .collect();
        found.sort();
        found.dedup();
        found
    }

    /// The catalogue's labels: what goes on recorded events and on the
    /// activities the engine decides about.
    pub fn own(&self, app: Option<&str>, domain: Option<&str>) -> Labels {
        self.resolve(app, domain, None, false)
    }

    /// The labels people see: the catalogue with the account's mappings.
    pub fn labels(&self, app: Option<&str>, domain: Option<&str>, section: Option<&str>) -> Labels {
        self.resolve(app, domain, section, true)
    }

    fn resolve(
        &self,
        app: Option<&str>,
        domain: Option<&str>,
        section: Option<&str>,
        mapped: bool,
    ) -> Labels {
        let domain = domain.map(|d| d.trim_end_matches('.').to_ascii_lowercase());
        let mut members: Vec<Matcher> = Vec::new();
        if let Some(app) = app {
            members.push(Matcher::App(app.to_owned()));
        }
        if let Some(domain) = &domain {
            let mut rest = domain.as_str();
            loop {
                members.push(Matcher::Domain(rest.to_owned()));
                match rest.split_once('.') {
                    Some((_, parent)) if parent.contains('.') => rest = parent,
                    _ => break,
                }
            }
        }

        // The service.
        let mut candidates: Vec<Candidate> = Vec::new();
        if let Some((entry, service)) = domain.as_deref().and_then(|d| self.catalog.domain_entry(d))
        {
            candidates.push(catalogue((3, entry.len()), service));
        }
        if let Some(service) = app.and_then(|a| self.catalog.service_of_app(a)) {
            candidates.push(catalogue((2, app.map_or(0, str::len)), service));
        }
        if mapped {
            candidates.extend(self.mapped(&members, |label| match label {
                Label::Service(s) => Some(s),
                Label::Category(_) => None,
            }));
        }
        let service = winner(candidates, |removed, label| removed == label).map(str::to_owned);

        // The category, from the service and anything more specific.
        let mut candidates: Vec<Candidate> = Vec::new();
        if let Some(service) = &service {
            if let Some(category) = self.catalog.category_of_service(service) {
                candidates.push(catalogue((1, service.len()), category));
            }
            members.push(Matcher::Service(service.clone()));
            if let Some(section) = section {
                members.push(Matcher::Section {
                    service: service.clone(),
                    section: section.to_owned(),
                });
            }
        }
        if mapped {
            candidates.extend(self.mapped(&members, |label| match label {
                Label::Category(c) => Some(c),
                Label::Service(_) => None,
            }));
        }
        let category = winner(candidates, category_covers).map(str::to_owned);
        Labels { service, category }
    }

    /// The latest mapping for each (member, label) pair whose member is one
    /// of `members`, as candidates.
    fn mapped<'a>(
        &'a self,
        members: &[Matcher],
        want: fn(&Label) -> Option<&String>,
    ) -> Vec<Candidate<'a>> {
        let mut latest: HashMap<(&Matcher, &str), Candidate<'a>> = HashMap::new();
        for (order, mapping) in &self.mappings {
            let Some(label) = want(&mapping.label) else {
                continue;
            };
            let Some(specificity) = mapping.member.specificity() else {
                continue;
            };
            if !members.contains(&mapping.member) {
                continue;
            }
            latest.insert(
                (&mapping.member, label.as_str()),
                Candidate {
                    specificity,
                    person: true,
                    order: Some(order),
                    add: mapping.op == MappingOp::Add,
                    label,
                },
            );
        }
        latest.into_values().collect()
    }
}

fn catalogue(specificity: (u8, usize), label: &str) -> Candidate<'_> {
    Candidate {
        specificity,
        person: false,
        order: None,
        add: true,
        label,
    }
}

/// The label of the most specific add not taken out by a removal ranked
/// above it. `covers(removed, label)` says whether a removal of `removed`
/// takes `label` out.
fn winner<'a>(
    mut candidates: Vec<Candidate<'a>>,
    covers: fn(&str, &str) -> bool,
) -> Option<&'a str> {
    candidates.sort_by(|a, b| {
        (b.specificity, b.person, b.order).cmp(&(a.specificity, a.person, a.order))
    });
    let mut removed: Vec<&str> = Vec::new();
    for c in candidates {
        if c.add {
            if !removed.iter().any(|r| covers(r, c.label)) {
                return Some(c.label);
            }
        } else {
            removed.push(c.label);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u32) -> EventId {
        EventId::new_unchecked(format!("01J{n:023}"))
    }

    fn map(labeler: &mut Labeler, n: u32, op: MappingOp, member: Matcher, label: Label) {
        labeler.add(TimeMs(i64::from(n)), id(n), Mapping { op, member, label });
    }

    fn category(name: &str) -> Label {
        Label::Category(name.into())
    }

    const YOUTUBE: &str = "com.google.android.youtube";

    #[test]
    fn mappings_override_the_catalogue() {
        let mut labeler = Labeler::new(Catalog::builtin());
        let youtube = labeler.labels(Some(YOUTUBE), None, None);
        assert_eq!(youtube.service.as_deref(), Some("youtube"));
        assert_eq!(youtube.category.as_deref(), Some("video"));

        let game = Matcher::App("org.example.game".into());
        map(&mut labeler, 1, MappingOp::Add, game, category("games"));
        let game = labeler.labels(Some("org.example.game"), None, None);
        assert_eq!(game.category.as_deref(), Some("games"));

        let service = Matcher::Service("youtube".into());
        map(
            &mut labeler,
            2,
            MappingOp::Remove,
            service,
            category("video"),
        );
        assert_eq!(labeler.labels(Some(YOUTUBE), None, None).category, None);

        let site = Matcher::Domain("example.org".into());
        map(
            &mut labeler,
            3,
            MappingOp::Add,
            site,
            Label::Service("example".into()),
        );
        let site = labeler.labels(Some("firefox"), Some("www.example.org"), None);
        assert_eq!(site.service.as_deref(), Some("example"));
    }

    #[test]
    fn own_labels_are_the_catalogues_alone() {
        let mut labeler = Labeler::new(Catalog::builtin());
        let service = Matcher::Service("youtube".into());
        map(
            &mut labeler,
            1,
            MappingOp::Remove,
            service,
            category("video"),
        );
        assert_eq!(labeler.labels(Some(YOUTUBE), None, None).category, None);
        assert_eq!(
            labeler.own(Some(YOUTUBE), None).category.as_deref(),
            Some("video")
        );
    }

    #[test]
    fn the_most_specific_member_wins() {
        let mut labeler = Labeler::new(Catalog::builtin());
        let shorts = Matcher::Section {
            service: "youtube".into(),
            section: "shorts".into(),
        };
        map(
            &mut labeler,
            1,
            MappingOp::Add,
            shorts,
            category("video/short-form"),
        );
        // A later mapping of the whole service is less specific.
        let service = Matcher::Service("youtube".into());
        map(
            &mut labeler,
            2,
            MappingOp::Add,
            service,
            category("entertainment"),
        );
        let in_shorts = labeler.labels(Some(YOUTUBE), None, Some("shorts"));
        assert_eq!(in_shorts.category.as_deref(), Some("video/short-form"));
        let elsewhere = labeler.labels(Some(YOUTUBE), None, Some("feed"));
        assert_eq!(elsewhere.category.as_deref(), Some("entertainment"));

        // A domain says more than the browser app it is in.
        let browser = Matcher::App("org.mozilla.firefox".into());
        map(
            &mut labeler,
            3,
            MappingOp::Add,
            browser,
            Label::Service("browsing".into()),
        );
        let site = labeler.labels(Some("org.mozilla.firefox"), Some("www.youtube.com"), None);
        assert_eq!(site.service.as_deref(), Some("youtube"));
        // A subdomain says more than its parent.
        let music = Matcher::Domain("music.youtube.com".into());
        map(
            &mut labeler,
            4,
            MappingOp::Add,
            music,
            Label::Service("music".into()),
        );
        let site = labeler.labels(Some("org.mozilla.firefox"), Some("music.youtube.com"), None);
        assert_eq!(site.service.as_deref(), Some("music"));
    }

    /// At equal specificity a person's mapping beats the catalogue, and the
    /// later of two mappings beats the earlier, by received time and then
    /// event id.
    #[test]
    fn ties_go_to_the_person_then_to_the_later_mapping() {
        let mut labeler = Labeler::new(Catalog::builtin());
        // The catalogue puts youtube under video by its service entry.
        let service = || Matcher::Service("youtube".into());
        map(
            &mut labeler,
            5,
            MappingOp::Add,
            service(),
            category("learning"),
        );
        assert_eq!(
            labeler
                .labels(Some(YOUTUBE), None, None)
                .category
                .as_deref(),
            Some("learning")
        );
        map(&mut labeler, 6, MappingOp::Add, service(), category("fun"));
        assert_eq!(
            labeler
                .labels(Some(YOUTUBE), None, None)
                .category
                .as_deref(),
            Some("fun")
        );
        // Same received time: the larger event id is the later.
        labeler.add(
            TimeMs(7),
            id(9),
            Mapping {
                op: MappingOp::Add,
                member: service(),
                label: category("zzz-later"),
            },
        );
        labeler.add(
            TimeMs(7),
            id(8),
            Mapping {
                op: MappingOp::Add,
                member: service(),
                label: category("aaa-earlier"),
            },
        );
        assert_eq!(
            labeler
                .labels(Some(YOUTUBE), None, None)
                .category
                .as_deref(),
            Some("zzz-later")
        );
    }

    #[test]
    fn a_removal_takes_out_the_categories_under_it() {
        let mut labeler = Labeler::new(Catalog::builtin());
        let whatsapp = labeler.labels(Some("com.whatsapp"), None, None);
        assert_eq!(whatsapp.category.as_deref(), Some("social/messaging"));
        let app = Matcher::App("com.whatsapp".into());
        map(&mut labeler, 1, MappingOp::Remove, app, category("social"));
        assert_eq!(
            labeler.labels(Some("com.whatsapp"), None, None).category,
            None
        );
    }
}
