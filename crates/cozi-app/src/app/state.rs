use std::sync::Arc;

use cozi_core::{Event, Shelf};

#[derive(Default)]
pub struct HomeState {
    pub shelves: Arc<[Shelf]>,
    pub status: Option<String>,
}

impl HomeState {
    pub fn apply(&mut self, event: Event) {
        match event {
            Event::Home { shelves, .. } => {
                self.shelves = shelves;
                self.status = None;
            }
            Event::Error { error, .. } => {
                self.status = Some(format!("{error} — {}", error.user_action()));
            }
            _ => {}
        }
    }
}
