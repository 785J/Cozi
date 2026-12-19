use cozi_core::{ProviderId, Shelf};

use super::PageSpec;

pub fn spec() -> PageSpec {
    PageSpec {
        title: "Anime",
        description: "Trending, popular, top-rated, and currently airing anime from AniList.",
        empty_title: "Anime catalog unavailable",
        empty_description: "AniList could not load the anime catalog. Check your connection and try again.",
        media_kind: None,
    }
}

pub fn shelves(source: &[Shelf]) -> Vec<Shelf> {
    source
        .iter()
        .filter_map(|shelf| {
            let items = shelf
                .items
                .iter()
                .filter(|item| item.primary_provider == ProviderId::AniList)
                .cloned()
                .collect::<Vec<_>>();
            (!items.is_empty()).then(|| Shelf {
                key: shelf.key.clone(),
                title: shelf.title.clone(),
                items,
            })
        })
        .collect()
}
