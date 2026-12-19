use cozi_core::Shelf;

use super::PageSpec;

pub fn spec() -> PageSpec {
    PageSpec {
        title: "Home",
        description: "Your movie and series catalogs, together in one place.",
        empty_title: "Your home is ready",
        empty_description: "Connect a catalog provider to start exploring movies and series.",
        media_kind: None,
    }
}

pub fn shelves(source: &[Shelf]) -> Vec<Shelf> {
    source.to_vec()
}
