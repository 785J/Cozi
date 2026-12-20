mod anime;
pub(super) mod details;
mod home;
mod movies;
pub(super) mod onboarding;
pub(super) mod search;
pub(super) mod settings;
mod tv;

use cozi_core::{MediaKind, Shelf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageSpec {
    pub title: &'static str,
    pub description: &'static str,
    pub empty_title: &'static str,
    pub empty_description: &'static str,
    pub media_kind: Option<MediaKind>,
}

pub fn spec(page: &str) -> PageSpec {
    match page {
        "Home" => home::spec(),
        "Movies" => movies::spec(),
        "TV" => tv::spec(),
        "Anime" => anime::spec(),
        "Details" => details::spec(),
        "Settings" => settings::spec(),
        "Trending" => PageSpec {
            title: "Trending",
            description: "Popular titles people are watching now.",
            empty_title: "Nothing here yet",
            empty_description: "Trending titles will appear when the catalog is available.",
            media_kind: None,
        },
        _ => PageSpec {
            title: "",
            description: "",
            empty_title: "Nothing here yet",
            empty_description: "This section will fill in as matching titles become available.",
            media_kind: None,
        },
    }
}

pub fn shelves(page: &str, source: &[Shelf]) -> Vec<Shelf> {
    match page {
        "Home" => home::shelves(source),
        "Movies" => movies::shelves(source),
        "TV" => tv::shelves(source),
        "Anime" => anime::shelves(source),
        "Trending" => source
            .iter()
            .filter(|shelf| shelf.key.0.contains("trending"))
            .cloned()
            .collect(),
        _ => Vec::new(),
    }
}

pub fn media_kind(page: &str) -> Option<MediaKind> {
    spec(page).media_kind
}
