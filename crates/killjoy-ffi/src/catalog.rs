//! The catalogue's names, so the app names categories and services as the
//! dashboard does: from the one catalogue the core resolves against
//! (`crates/killjoy-catalog`, `docs/catalogue.md`).

use killjoy_catalog::Catalog;

/// A category in the catalogue's tree.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CategoryView {
    /// Its path: `games`, or `games/launchers` under it. A rule on a path
    /// covers every category under it.
    pub path: String,
    /// What people see, such as `Launchers and stores`.
    pub name: String,
    /// One line on what belongs in it.
    pub about: String,
}

/// Every category in the catalogue, by path, so each parent comes just
/// before the categories under it.
#[uniffi::export]
pub fn catalog_categories() -> Vec<CategoryView> {
    Catalog::builtin()
        .categories()
        .map(|(path, category)| CategoryView {
            path: path.to_owned(),
            name: category.name.clone(),
            about: category.about.clone(),
        })
        .collect()
}

/// The name people see for a catalogue service, such as `YouTube` for
/// `youtube`. `None` for a service the catalogue doesn't name.
#[uniffi::export]
pub fn service_name(service: String) -> Option<String> {
    Catalog::builtin().service_name(&service).map(str::to_owned)
}

/// A name for an id nothing names: `hacker_news` to `Hacker news`, as the
/// app does for a category or service only a mapping knows.
pub(crate) fn humanize(id: &str) -> String {
    let spaced = id.replace(['_', '-'], " ");
    let words: Vec<&str> = spaced.split_whitespace().collect();
    let joined = words.join(" ");
    let mut chars = joined.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_tree_and_its_services() {
        let categories = catalog_categories();
        let games = categories.iter().position(|c| c.path == "games").unwrap();
        assert_eq!(categories[games + 1].path, "games/launchers");
        assert_eq!(categories[games + 1].name, "Launchers and stores");
        assert!(categories.iter().all(|c| !c.about.is_empty()));
        assert_eq!(service_name("youtube".into()).as_deref(), Some("YouTube"));
        assert_eq!(service_name("no_such_service".into()), None);
        assert_eq!(humanize("hacker_news"), "Hacker news");
    }
}
