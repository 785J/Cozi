use super::PageSpec;

pub fn spec() -> PageSpec {
    PageSpec {
        title: "",
        description: "",
        empty_title: "Choose a title",
        empty_description: "Select a movie, series, or anime title to see its details.",
        media_kind: None,
    }
}
