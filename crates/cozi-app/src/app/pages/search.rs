use std::rc::Rc;

use super::super::controller::AppState;
use cozi_ui::MainWindow;
use slint::ComponentHandle;

use std::time::Duration;

use slint::{Timer, TimerMode};

pub(in crate::app) fn connect_callbacks(
    ui: &MainWindow,
    controller: &Rc<std::cell::RefCell<AppState>>,
) {
    let controller_for_search = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_search_requested(move |query| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_search.borrow_mut();
        controller.request_search(query.to_string());
        controller.sync(&ui);
    });

    let controller_for_search_commit = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_search_committed(move |query| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_search_commit.borrow_mut();
        controller.record_recent_search(&query);
        controller.sync(&ui);
    });

    let quick_search_timer = Rc::new(Timer::default());
    let idle_timer = Rc::clone(&quick_search_timer);
    let idle_controller = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_quick_search_activity(move || {
        idle_timer.stop();
        let weak = weak.clone();
        let controller = Rc::clone(&idle_controller);
        idle_timer.start(TimerMode::SingleShot, Duration::from_secs(5), move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if !ui.get_quick_search_visible() {
                return;
            }
            let query = ui.get_quick_search_query().to_string();
            ui.set_quick_search_visible(false);
            ui.set_quick_search_query(String::new().into());
            if query.trim().chars().count() >= 2 {
                let mut controller = controller.borrow_mut();
                controller.active_page = "Search".into();
                controller.record_recent_search(&query);
                controller.request_search(query);
                controller.sync(&ui);
            }
        });
    });

    let dismiss_timer = Rc::clone(&quick_search_timer);
    ui.on_quick_search_dismissed(move || dismiss_timer.stop());

    let controller_for_search_filter = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_search_filter_selected(move |filter| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_search_filter.borrow_mut();
        controller.search_filter = filter.to_string();
        controller.sync(&ui);
    });

    let controller_for_clear_recent = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_clear_recent_searches(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_clear_recent.borrow_mut();
        controller.recently_viewed.clear();
        controller.sync(&ui);
    });

    let controller_for_clear_history = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_clear_search_history_requested(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_clear_history.borrow_mut();
        controller.clear_search_history();
        controller.sync(&ui);
    });
}
