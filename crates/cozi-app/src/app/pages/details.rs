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

use std::rc::Rc;

use super::super::controller::AppState;
use cozi_ui::MainWindow;
use slint::ComponentHandle;

use cozi_core::TitleId;

pub(in crate::app) fn connect_callbacks(
    ui: &MainWindow,
    controller: &Rc<std::cell::RefCell<AppState>>,
) {
    let controller_for_details = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_details_requested(move |id| {
        let Ok(id) = id.parse::<i64>() else {
            tracing::warn!(id = %id, "invalid title ID from details button");
            return;
        };
        let mut controller = controller_for_details.borrow_mut();
        controller.open_details(TitleId(id));
        if let Some(ui) = weak.upgrade() {
            controller.sync(&ui);
        }
    });

    let controller_for_info = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_image_info_requested(move |id| {
        let Ok(id) = id.parse::<i64>() else {
            tracing::warn!(id = %id, "invalid title ID from info action");
            return;
        };
        let mut controller = controller_for_info.borrow_mut();
        controller.open_details(TitleId(id));
        if let Some(ui) = weak.upgrade() {
            controller.sync(&ui);
        }
    });
    let weak = ui.as_weak();
    ui.on_add_requested(move |id| {
        tracing::debug!(%id, "watchlist action requested");
        if let Some(ui) = weak.upgrade() {
            ui.set_toast_message("Watchlist actions are not connected yet".into());
        }
    });
    let weak = ui.as_weak();
    ui.on_play_requested(move |id| {
        tracing::debug!(%id, "playback action requested");
        if let Some(ui) = weak.upgrade() {
            ui.set_toast_message("Playback is not connected yet".into());
        }
    });
}
