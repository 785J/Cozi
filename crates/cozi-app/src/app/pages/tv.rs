use cozi_core::{MediaKind, Shelf};

use super::PageSpec;

pub fn spec() -> PageSpec {
    PageSpec {
        title: "TV Shows",
        description: "Browse series catalogs and filter by genres from TMDB.",
        empty_title: "No TV shows yet",
        empty_description: "Series catalogs will appear here when the provider responds.",
        media_kind: Some(MediaKind::Series),
    }
}

pub fn shelves(source: &[Shelf]) -> Vec<Shelf> {
    source
        .iter()
        .filter_map(|shelf| {
            let items = shelf
                .items
                .iter()
                .filter(|item| item.kind == MediaKind::Series)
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
