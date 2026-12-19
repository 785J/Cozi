use cozi_core::{MediaKind, Shelf};

use super::PageSpec;

pub fn spec() -> PageSpec {
    PageSpec {
        title: "Movies",
        description: "Browse movie catalogs and filter by genres from TMDB.",
        empty_title: "No movies yet",
        empty_description: "Movie catalogs will appear here when the provider responds.",
        media_kind: Some(MediaKind::Movie),
    }
}

pub fn shelves(source: &[Shelf]) -> Vec<Shelf> {
    filter_by_kind(source, MediaKind::Movie)
}

fn filter_by_kind(source: &[Shelf], kind: MediaKind) -> Vec<Shelf> {
    source
        .iter()
        .filter_map(|shelf| {
            let items = shelf
                .items
                .iter()
                .filter(|item| item.kind == kind)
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
