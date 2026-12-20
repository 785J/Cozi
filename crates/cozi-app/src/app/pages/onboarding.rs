use std::rc::Rc;

use super::super::controller::AppState;
use cozi_ui::MainWindow;
use slint::ComponentHandle;

pub(in crate::app) fn connect_callbacks(
    ui: &MainWindow,
    controller: &Rc<std::cell::RefCell<AppState>>,
) {
    let controller_for_edit = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_edit_onboarding_requested(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_edit.borrow_mut();
        controller.start_onboarding();
        controller.sync(&ui);
    });

    let controller_for_country = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_onboarding_country_selected(move |country| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_country.borrow_mut();
        controller.set_onboarding_country(country.to_string());
        controller.sync(&ui);
    });

    let controller_for_language = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_onboarding_language_toggled(move |language| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_language.borrow_mut();
        controller.toggle_onboarding_language(language.to_string());
        controller.sync(&ui);
    });

    let controller_for_content_type = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_onboarding_content_type_toggled(move |content_type| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_content_type.borrow_mut();
        controller.toggle_onboarding_content_type(&content_type);
        controller.sync(&ui);
    });

    let controller_for_genre = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_onboarding_genre_toggled(move |genre| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_genre.borrow_mut();
        controller.toggle_onboarding_genre(genre.to_string());
        controller.sync(&ui);
    });

    let controller_for_person = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_onboarding_person_toggled(move |person_id| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_person.borrow_mut();
        controller.toggle_onboarding_person(&person_id);
        controller.sync(&ui);
    });

    let controller_for_title = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_onboarding_title_toggled(move |title_id, media_type| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_title.borrow_mut();
        controller.toggle_onboarding_title(&title_id, &media_type);
        controller.sync(&ui);
    });

    let controller_for_search = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_onboarding_person_search_requested(move |query| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_search.borrow_mut();
        controller.search_onboarding_people(query.to_string());
        controller.sync(&ui);
    });

    let controller_for_back = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_onboarding_back_requested(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_back.borrow_mut();
        controller.back_onboarding();
        controller.sync(&ui);
    });

    let controller_for_skip = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_onboarding_skip_requested(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_skip.borrow_mut();
        controller.skip_onboarding_step();
        controller.sync(&ui);
    });

    let controller_for_next = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_onboarding_next_requested(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_next.borrow_mut();
        controller.advance_onboarding();
        controller.sync(&ui);
    });
}
