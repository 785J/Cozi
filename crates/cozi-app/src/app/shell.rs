use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cozi_core::{
    Command, EngineConfig, Event, ImageKey, ImageKind, MediaKind, RequestId, Shelf, TitleDetails,
    TitleId, TitleSummary,
};
use cozi_engine::{Engine, EngineHandle};
use cozi_ui::bitmap_to_slint_image_sized;
use slint::winit_030::WinitWindowAccessor;
use slint::{Image, ModelRc, Timer, TimerMode, VecModel};

use super::state::HomeState;

slint::include_modules!();

const RENDER_IMAGE_CACHE_CAP_BYTES: usize = 32 * 1024 * 1024;
const ENGINE_BITMAP_CACHE_CAP_BYTES: u64 = 16 * 1024 * 1024;
const EVENT_POLL_INTERVAL: Duration = Duration::from_millis(75);
const HERO_INTERVAL: Duration = Duration::from_secs(8);
const HERO_RETRY_INTERVAL: Duration = Duration::from_secs(1);
const HERO_RETRY_LIMIT: u8 = 5;
const HERO_CROSSFADE_DURATION: Duration = Duration::from_millis(750);

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .with_winit_window_attributes_hook(|attributes| {
            attributes
                .with_inner_size(slint::winit_030::winit::dpi::LogicalSize::new(
                    1280.0, 800.0,
                ))
                .with_resizable(true)
                .with_maximized(true)
                .with_min_inner_size(slint::winit_030::winit::dpi::LogicalSize::new(720.0, 480.0))
        })
        .select()?;

    let ui = MainWindow::new()?;
    ui.window().set_rendering_notifier(|state, graphics_api| {
        if matches!(state, slint::RenderingState::RenderingSetup) {
            tracing::info!(
                backend = "winit",
                renderer = "FemtoVG",
                graphics_api = ?graphics_api,
                "Slint renderer initialized"
            );
        }
    })?;
    ui.set_window_maximized(true);
    let mut engine_config = EngineConfig::default();
    engine_config.bitmap_ram_cap_bytes = ENGINE_BITMAP_CACHE_CAP_BYTES;
    let engine = Engine::spawn(engine_config)?;
    let handle = engine.handle();
    let controller = Rc::new(std::cell::RefCell::new(AppState::new(
        engine,
        handle.clone(),
    )));
    controller.borrow_mut().refresh_home();
    controller.borrow_mut().sync(&ui);

    connect_callbacks(&ui, &controller);
    connect_window_events(&ui, &controller);
    update_system_appearance(&ui, &controller);

    let event_rx = handle.event_rx.clone();
    let weak = ui.as_weak();
    let event_controller = Rc::clone(&controller);
    let event_timer = Timer::default();
    event_timer.start(TimerMode::Repeated, EVENT_POLL_INTERVAL, move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut events = Vec::new();
        while let Ok(event) = event_rx.try_recv() {
            events.push(event);
        }
        if events.is_empty() {
            return;
        }
        let mut controller = event_controller.borrow_mut();
        if events.into_iter().fold(false, |needs_sync, event| {
            controller.apply_event(event) || needs_sync
        }) {
            controller.sync(&ui);
        }
    });

    let weak = ui.as_weak();
    let hero_controller = Rc::clone(&controller);
    let hero_timer = Timer::default();
    hero_timer.start(TimerMode::Repeated, HERO_RETRY_INTERVAL, move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = hero_controller.borrow_mut();
        if controller.finish_hero_transition(Instant::now()) {
            controller.sync(&ui);
        }
        if Instant::now() < controller.next_hero_at {
            return;
        }
        if controller.advance_hero() {
            controller.hero_retries = 0;
            controller.next_hero_at = Instant::now() + HERO_INTERVAL;
            controller.sync(&ui);
        } else {
            controller.hero_retries = controller.hero_retries.saturating_add(1);
            controller.next_hero_at = Instant::now() + HERO_RETRY_INTERVAL;
        }
    });

    ui.show()?;
    ui.window().set_maximized(true);
    update_system_appearance(&ui, &controller);
    let event_loop_result = slint::run_event_loop();

    event_timer.stop();
    hero_timer.stop();
    drop(event_timer);
    drop(hero_timer);
    drop(ui);

    if let Some(engine) = controller.borrow_mut().engine.take() {
        engine.shutdown();
    }

    event_loop_result?;
    Ok(())
}

fn connect_callbacks(ui: &MainWindow, controller: &Rc<std::cell::RefCell<AppState>>) {
    let controller_for_page = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_page_selected(move |page| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_page.borrow_mut();
        controller.active_page = page.to_string();
        controller.sync(&ui);
    });

    let controller_for_genre = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_genre_selected(move |genre| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_genre.borrow_mut();
        controller.select_genre(&genre);
        controller.sync(&ui);
    });

    let controller_for_refresh = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_refresh_requested(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut controller = controller_for_refresh.borrow_mut();
        controller.refresh_home();
        controller.sync(&ui);
    });

    let controller_for_details = Rc::clone(controller);
    ui.on_details_requested(move |id| match id.parse::<i64>() {
        Ok(id) => controller_for_details
            .borrow_mut()
            .request_details(TitleId(id)),
        Err(error) => tracing::warn!(%error, id = %id, "invalid title ID from details button"),
    });

    ui.on_image_info_requested(|id| {
        tracing::debug!(%id, "title info requested");
    });
    ui.on_add_requested(|id| {
        tracing::debug!(%id, "add-to-list requested");
    });
    ui.on_play_requested(|id| {
        tracing::debug!(%id, "play requested");
    });

    let controller_for_theme = Rc::clone(controller);
    ui.on_theme_mode_changed(move |dark| {
        let mut controller = controller_for_theme.borrow_mut();
        controller.follows_system = false;
        controller.system_dark = dark;
    });

    let controller_for_system = Rc::clone(controller);
    let weak = ui.as_weak();
    ui.on_follow_system_requested(move || {
        if let Some(ui) = weak.upgrade() {
            let mut controller = controller_for_system.borrow_mut();
            controller.follows_system = true;
            controller.sync(&ui);
        }
        update_system_appearance_from_winit(&weak, &controller_for_system);
    });

    let weak = ui.as_weak();
    ui.on_minimize_requested(move || {
        with_native_window(&weak, "minimize", |window| window.set_minimized(true));
    });

    let weak = ui.as_weak();
    ui.on_maximize_requested(move || {
        if let Some(ui) = weak.upgrade() {
            let maximized = !ui.window().is_maximized();
            ui.window().set_maximized(maximized);
            ui.set_window_maximized(maximized);
        }
    });

    let weak = ui.as_weak();
    ui.on_close_requested(move || {
        with_native_window(&weak, "close", |window| window.set_visible(false));
        if let Err(error) = slint::quit_event_loop() {
            tracing::error!(%error, "failed to quit Slint event loop");
        }
    });
}

fn connect_window_events(ui: &MainWindow, controller: &Rc<std::cell::RefCell<AppState>>) {
    let weak = ui.as_weak();
    let event_controller = Rc::clone(controller);
    #[cfg(target_os = "windows")]
    let native_shell_attached = Rc::new(std::cell::Cell::new(false));
    #[cfg(target_os = "windows")]
    let native_shell_attached_for_event = Rc::clone(&native_shell_attached);
    ui.window().on_winit_window_event(move |window, event| {
        #[cfg(target_os = "windows")]
        if matches!(
            event,
            slint::winit_030::winit::event::WindowEvent::Resized(_)
        ) && !native_shell_attached_for_event.replace(true)
            && let Some(ui) = weak.upgrade()
            && let Err(error) = native_shell::attach(&ui)
        {
            tracing::warn!(%error, "could not configure the native Windows window frame");
        }

        match event {
            slint::winit_030::winit::event::WindowEvent::ThemeChanged(theme) => {
                let mut controller = event_controller.borrow_mut();
                if controller.follows_system {
                    controller.system_dark = *theme == slint::winit_030::winit::window::Theme::Dark;
                    if let Some(ui) = weak.upgrade() {
                        controller.sync(&ui);
                    }
                }
            }
            slint::winit_030::winit::event::WindowEvent::Resized(_)
            | slint::winit_030::winit::event::WindowEvent::Moved(_) => {
                if let Some(ui) = weak.upgrade()
                    && let Some(maximized) =
                        window.with_winit_window(|native_window| native_window.is_maximized())
                {
                    if ui.get_window_maximized() != maximized {
                        ui.set_window_maximized(maximized);
                    }
                }
            }
            _ => {}
        }
        slint::winit_030::EventResult::Propagate
    });
}

fn update_system_appearance(ui: &MainWindow, controller: &Rc<std::cell::RefCell<AppState>>) {
    let Some(dark) = ui
        .window()
        .with_winit_window(|window| window.theme())
        .flatten()
        .map(|theme| theme == slint::winit_030::winit::window::Theme::Dark)
    else {
        return;
    };
    let mut controller = controller.borrow_mut();
    if controller.follows_system {
        controller.system_dark = dark;
        controller.sync(ui);
    }
}

fn update_system_appearance_from_winit(
    weak: &slint::Weak<MainWindow>,
    controller: &Rc<std::cell::RefCell<AppState>>,
) {
    let Some(ui) = weak.upgrade() else {
        return;
    };
    update_system_appearance(&ui, controller);
}

fn with_native_window(
    weak: &slint::Weak<MainWindow>,
    operation: &'static str,
    action: impl FnOnce(&slint::winit_030::winit::window::Window),
) {
    let Some(ui) = weak.upgrade() else {
        return;
    };
    if ui.window().with_winit_window(action).is_none() {
        tracing::warn!(operation, "could not access the native window");
    }
}

#[cfg(target_os = "windows")]
mod native_shell {
    use super::MainWindow;
    use slint::ComponentHandle;
    use slint::winit_030::WinitWindowAccessor;
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::cell::Cell;
    use windows_sys::Win32::Foundation::{
        GetLastError, HWND, LPARAM, LRESULT, RECT, SetLastError, WPARAM,
    };
    use windows_sys::Win32::Graphics::Dwm::{
        DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmExtendFrameIntoClientArea,
        DwmSetWindowAttribute,
    };
    use windows_sys::Win32::UI::Controls::MARGINS;
    use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT, TrackMouseEvent,
    };
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_STYLE, GetWindowLongPtrW, GetWindowRect, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT,
        HTCLIENT, HTLEFT, HTMAXBUTTON, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, IsZoomed,
        NCCALCSIZE_PARAMS, SM_CXFRAME, SM_CXPADDEDBORDER, SM_CYFRAME, SW_MAXIMIZE, SW_RESTORE,
        SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos,
        ShowWindow, WM_NCACTIVATE, WM_NCCALCSIZE, WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDOWN,
        WM_NCMOUSELEAVE, WM_NCMOUSEMOVE, WM_NCPAINT, WM_SETCURSOR, WS_CAPTION, WS_MAXIMIZEBOX,
        WS_MINIMIZEBOX, WS_SYSMENU, WS_THICKFRAME,
    };

    const SUBCLASS_ID: usize = 0x525553545245414D;

    struct NativeShellState {
        ui: slint::Weak<MainWindow>,
        maximize_hovered: Cell<bool>,
    }

    pub fn attach(ui: &MainWindow) -> Result<(), String> {
        let hwnd = ui
            .window()
            .with_winit_window(|window| {
                let handle = window
                    .window_handle()
                    .map_err(|error| format!("get Slint HWND: {error}"))?;
                match handle.as_raw() {
                    RawWindowHandle::Win32(handle) => Ok(handle.hwnd.get() as HWND),
                    _ => Err("Slint returned a non-Win32 window handle".to_string()),
                }
            })
            .ok_or_else(|| "Slint's Winit window is not available".to_string())??;

        unsafe {
            SetLastError(0);
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
            if style == 0 {
                let error = GetLastError();
                if error != 0 {
                    return Err(format!(
                        "get native window style failed with Win32 error {error}"
                    ));
                }
            }
            let style = style as u32
                | WS_CAPTION
                | WS_THICKFRAME
                | WS_MINIMIZEBOX
                | WS_MAXIMIZEBOX
                | WS_SYSMENU;

            SetLastError(0);
            let previous_style = SetWindowLongPtrW(hwnd, GWL_STYLE, style as isize);
            if previous_style == 0 {
                let error = GetLastError();
                if error != 0 {
                    return Err(format!(
                        "set native window style failed with Win32 error {error}"
                    ));
                }
            }

            let state = Box::into_raw(Box::new(NativeShellState {
                ui: ui.as_weak(),
                maximize_hovered: Cell::new(false),
            }));
            SetLastError(0);
            if SetWindowSubclass(
                hwnd,
                Some(native_subclass_proc),
                SUBCLASS_ID,
                state as usize,
            ) == 0
            {
                let error = GetLastError();
                drop(Box::from_raw(state));
                return Err(format!(
                    "install native window subclass failed with Win32 error {error}"
                ));
            }

            let margins = MARGINS {
                cxLeftWidth: 0,
                cxRightWidth: 0,
                cyTopHeight: 1,
                cyBottomHeight: 0,
            };
            let result = DwmExtendFrameIntoClientArea(hwnd, &margins);
            if result < 0 {
                return Err(format!(
                    "extend DWM frame failed with HRESULT 0x{:08X}",
                    result as u32
                ));
            }

            let corner_preference = DWMWCP_ROUND;
            let result = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                (&corner_preference as *const i32).cast(),
                std::mem::size_of_val(&corner_preference) as u32,
            );
            if result < 0 {
                return Err(format!(
                    "set DWM corner preference failed with HRESULT 0x{:08X}",
                    result as u32
                ));
            }

            if SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER,
            ) == 0
            {
                return Err(format!(
                    "refresh native window frame failed with Win32 error {}",
                    GetLastError()
                ));
            }
        }

        Ok(())
    }

    unsafe extern "system" fn native_subclass_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        subclass_id: usize,
        reference_data: usize,
    ) -> LRESULT {
        if message == WM_NCCALCSIZE {
            if unsafe { IsZoomed(hwnd) } != 0 {
                let rect = if wparam != 0 {
                    unsafe { (lparam as *mut NCCALCSIZE_PARAMS).as_mut() }
                        .map(|params| &mut params.rgrc[0])
                } else {
                    unsafe { (lparam as *mut RECT).as_mut() }
                };
                if let Some(rect) = rect {
                    inset_maximized_client_rect(hwnd, rect);
                }
            }
            return 0;
        }

        if message == WM_NCHITTEST {
            let coordinates = lparam as u32;
            let x = i32::from(coordinates as u16 as i16);
            let y = i32::from((coordinates >> 16) as u16 as i16);

            if unsafe { IsZoomed(hwnd) } != 0 {
                if is_maximize_button(hwnd, x, y) {
                    return HTMAXBUTTON as isize;
                }
                return HTCLIENT as isize;
            }

            let mut bounds = RECT::default();
            if unsafe { GetWindowRect(hwnd, &mut bounds) } != 0 {
                let dpi = unsafe { GetDpiForWindow(hwnd) };
                let dpi = if dpi == 0 { 96 } else { dpi };
                let edge_x = (unsafe { GetSystemMetricsForDpi(SM_CXFRAME, dpi) }
                    + unsafe { GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi) })
                .max(1);
                let edge_y = (unsafe { GetSystemMetricsForDpi(SM_CYFRAME, dpi) }
                    + unsafe { GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi) })
                .max(1);
                let left = x >= bounds.left && x < bounds.left + edge_x;
                let right = x < bounds.right && x >= bounds.right - edge_x;
                let top = y >= bounds.top && y < bounds.top + edge_y;
                let bottom = y < bounds.bottom && y >= bounds.bottom - edge_y;

                let corner = match (left, right, top, bottom) {
                    (true, _, true, _) => Some(HTTOPLEFT),
                    (_, true, true, _) => Some(HTTOPRIGHT),
                    (true, _, _, true) => Some(HTBOTTOMLEFT),
                    (_, true, _, true) => Some(HTBOTTOMRIGHT),
                    _ => None,
                };
                if let Some(hit) = corner {
                    return hit as isize;
                }
                if is_maximize_button(hwnd, x, y) {
                    return HTMAXBUTTON as isize;
                }

                let edge = match (left, right, top, bottom) {
                    (true, _, _, _) => Some(HTLEFT),
                    (_, true, _, _) => Some(HTRIGHT),
                    (_, _, true, _) => Some(HTTOP),
                    (_, _, _, true) => Some(HTBOTTOM),
                    _ => None,
                };
                if let Some(hit) = edge {
                    return hit as isize;
                }
                if x >= bounds.left && x < bounds.right && y >= bounds.top && y < bounds.bottom {
                    return HTCLIENT as isize;
                }
            } else {
                return HTCLIENT as isize;
            }
        }

        if message == WM_NCMOUSEMOVE {
            let hovered = wparam == HTMAXBUTTON as usize;
            if hovered && set_maximize_hovered(reference_data, true) {
                let mut tracking = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE | TME_NONCLIENT,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                if unsafe { TrackMouseEvent(&mut tracking) } == 0 {
                    set_maximize_hovered(reference_data, false);
                    tracing::warn!(
                        error = unsafe { GetLastError() },
                        "could not track maximize-button hover leave"
                    );
                }
            } else if !hovered {
                set_maximize_hovered(reference_data, false);
            }
            return unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
        }

        if message == WM_NCMOUSELEAVE {
            set_maximize_hovered(reference_data, false);
            return unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
        }

        if message == WM_NCLBUTTONDOWN && wparam == HTMAXBUTTON as usize {
            let command = if unsafe { IsZoomed(hwnd) } != 0 {
                SW_RESTORE
            } else {
                SW_MAXIMIZE
            };
            unsafe {
                ShowWindow(hwnd, command);
            }
            return 0;
        }

        if message == WM_NCPAINT {
            return 0;
        }

        if message == WM_NCACTIVATE {
            return 1;
        }

        if message == WM_SETCURSOR {
            return unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
        }

        if message == WM_NCDESTROY {
            unsafe {
                RemoveWindowSubclass(hwnd, Some(native_subclass_proc), subclass_id);
                drop(Box::from_raw(reference_data as *mut NativeShellState));
            }
        }
        unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
    }

    fn set_maximize_hovered(reference_data: usize, hovered: bool) -> bool {
        let Some(state) = (unsafe { (reference_data as *const NativeShellState).as_ref() }) else {
            return false;
        };
        let changed = state.maximize_hovered.replace(hovered) != hovered;
        if changed {
            if let Some(ui) = state.ui.upgrade() {
                ui.set_native_maximize_hovered(hovered);
            }
        }
        changed
    }

    fn is_maximize_button(hwnd: HWND, screen_x: i32, screen_y: i32) -> bool {
        let Some((client_x, client_y, client_width, min_y)) =
            client_coordinates(hwnd, screen_x, screen_y)
        else {
            return false;
        };
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        let dpi = if dpi == 0 { 96 } else { dpi };
        let logical_size_to_pixels = |size: i32| (size * dpi as i32 + 48) / 96;
        let button_width = logical_size_to_pixels(46);
        let button_height = logical_size_to_pixels(40);

        client_x >= client_width - button_width * 2
            && client_x < client_width - button_width
            && client_y >= min_y
            && client_y < button_height
    }

    fn client_coordinates(
        hwnd: HWND,
        screen_x: i32,
        screen_y: i32,
    ) -> Option<(i32, i32, i32, i32)> {
        let mut bounds = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut bounds) } == 0 {
            return None;
        }

        let dpi = unsafe { GetDpiForWindow(hwnd) };
        let dpi = if dpi == 0 { 96 } else { dpi };
        let border_x = (unsafe { GetSystemMetricsForDpi(SM_CXFRAME, dpi) }
            + unsafe { GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi) })
        .max(0);
        let border_y = (unsafe { GetSystemMetricsForDpi(SM_CYFRAME, dpi) }
            + unsafe { GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi) })
        .max(0);
        let maximized = unsafe { IsZoomed(hwnd) } != 0;
        let client_left = bounds.left + if maximized { border_x } else { 0 };
        let client_right = bounds.right - if maximized { border_x } else { 0 };
        let client_top = bounds.top + if maximized { border_y } else { 0 };
        let client_x = screen_x - client_left;
        let client_y = screen_y - client_top;
        let min_y = if maximized { 0 } else { border_y.max(1) };

        Some((client_x, client_y, client_right - client_left, min_y))
    }

    fn inset_maximized_client_rect(hwnd: HWND, rect: &mut RECT) {
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        let dpi = if dpi == 0 { 96 } else { dpi };
        let border_x = (unsafe { GetSystemMetricsForDpi(SM_CXFRAME, dpi) }
            + unsafe { GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi) })
        .max(0);
        let border_y = (unsafe { GetSystemMetricsForDpi(SM_CYFRAME, dpi) }
            + unsafe { GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi) })
        .max(0);
        rect.left += border_x;
        rect.right -= border_x;
        rect.top += border_y;
        rect.bottom -= border_y;
    }
}

struct AppState {
    home: HomeState,
    active_page: String,
    images: ImageCache,
    requested_images: HashSet<ImageKey>,
    title_details: HashMap<TitleId, Arc<TitleDetails>>,
    requested_details: HashSet<TitleId>,
    next_request_id: u64,
    hero_index: usize,
    previous_hero_backdrop: Option<Image>,
    transition_title: Option<TitleId>,
    hero_transition_until: Option<Instant>,
    genre_filter: Option<(MediaKind, u32, RequestId, Option<Arc<Shelf>>)>,
    follows_system: bool,
    system_dark: bool,
    hero_retries: u8,
    next_hero_at: Instant,
    engine: Option<Engine>,
    handle: EngineHandle,
}

impl AppState {
    fn new(engine: Engine, handle: EngineHandle) -> Self {
        Self {
            home: HomeState::default(),
            active_page: "Movies".to_string(),
            images: ImageCache::default(),
            requested_images: HashSet::new(),
            title_details: HashMap::new(),
            requested_details: HashSet::new(),
            next_request_id: 2,
            hero_index: 0,
            previous_hero_backdrop: None,
            transition_title: None,
            hero_transition_until: None,
            genre_filter: None,
            follows_system: true,
            system_dark: true,
            hero_retries: 0,
            next_hero_at: Instant::now() + HERO_INTERVAL,
            engine: Some(engine),
            handle,
        }
    }

    fn apply_event(&mut self, event: Event) -> bool {
        if let Event::Error { request_id, .. } = &event
            && self
                .genre_filter
                .as_ref()
                .is_some_and(|(_, _, pending, _)| pending == request_id)
        {
            self.genre_filter = None;
        }
        match event {
            Event::Discovered { request_id, shelf } => {
                if let Some((_, _, pending, result)) = self.genre_filter.as_mut()
                    && *pending == request_id
                {
                    *result = Some(shelf);
                    return true;
                }
                false
            }
            Event::Details { details, .. } => {
                if let Some(key) = logo_image_key(&details) {
                    self.request_image(key);
                }
                self.title_details.insert(details.summary.id, details);
                true
            }
            Event::ImageReady { key, bitmap } => {
                self.requested_images.remove(&key);
                let target_size = match key.kind {
                    ImageKind::Poster => Some((400, 600)),
                    ImageKind::Backdrop => Some((1280, 720)),
                    ImageKind::Logo => Some((1000, 500)),
                    ImageKind::Profile | ImageKind::Still => None,
                };
                match bitmap_to_slint_image_sized(&bitmap, target_size) {
                    Ok(image) => {
                        let size = image.size();
                        let byte_size = (size.width as usize)
                            .saturating_mul(size.height as usize)
                            .saturating_mul(4);
                        self.images.insert(key, image, byte_size);
                        true
                    }
                    Err(error) => {
                        tracing::warn!(%error, "could not convert downloaded image for Slint");
                        false
                    }
                }
            }
            Event::ImageFailed { key, error } => {
                self.requested_images.remove(&key);
                tracing::debug!(%error, ?key, "image request failed");
                false
            }
            event @ Event::Home { .. } | event @ Event::Error { .. } => {
                self.home.apply(event);
                true
            }
            Event::SearchResults { .. }
            | Event::HostHealthChanged { .. }
            | Event::Diagnostics { .. } => false,
        }
    }

    fn sync(&mut self, ui: &MainWindow) {
        let shelves = self.shelves_for_page();
        let slides = shelves
            .first()
            .map(|shelf| shelf.items.iter().take(10).collect::<Vec<_>>())
            .unwrap_or_default();
        let active_index = self.hero_index.checked_rem(slides.len()).unwrap_or(0);

        for shelf in &shelves {
            for item in shelf.items.iter().take(10) {
                if let Some(key) = image_key(item, ImageKind::Poster, "w342") {
                    self.request_image(key);
                }
            }
        }

        if !slides.is_empty() {
            for index in [active_index, (active_index + 1) % slides.len()] {
                if let Some(key) = image_key(slides[index], ImageKind::Backdrop, "w1280") {
                    self.request_image(key);
                }
                self.request_details(slides[index].id);
            }
        }
        self.retain_active_hero_images(&slides, active_index);

        let shelf_models = shelves
            .iter()
            .map(|shelf| {
                let items = shelf
                    .items
                    .iter()
                    .take(10)
                    .map(|item| self.media_model(item, false))
                    .collect::<Vec<_>>();
                ShelfModel {
                    key: shelf.key.0.clone().into(),
                    title: shelf.title.clone().into(),
                    items: ModelRc::new(VecModel::from(items)),
                }
            })
            .collect::<Vec<_>>();
        ui.set_shelves(ModelRc::new(VecModel::from(shelf_models)));

        let featured = slides.get(active_index).copied();
        ui.set_has_featured(featured.is_some());
        if let Some(item) = featured {
            ui.set_featured_item(self.media_model(item, true));
            let backdrop =
                image_key(item, ImageKind::Backdrop, "w1280").and_then(|key| self.images.get(&key));
            ui.set_has_hero_backdrop(backdrop.is_some());
            ui.set_hero_backdrop(backdrop.unwrap_or_default());
            let logo = self
                .title_details
                .get(&item.id)
                .and_then(|details| logo_image_key(details))
                .and_then(|key| self.images.get(&key));
            ui.set_has_hero_logo(logo.is_some());
            ui.set_hero_logo(logo.unwrap_or_default());
            let previous = if self.transition_title == Some(item.id) {
                self.previous_hero_backdrop.clone()
            } else {
                None
            };
            ui.set_has_previous_hero_backdrop(previous.is_some());
            ui.set_previous_hero_backdrop(previous.unwrap_or_default());
        } else {
            ui.set_featured_item(MediaSummary::default());
            ui.set_has_hero_backdrop(false);
            ui.set_hero_backdrop(Image::default());
            ui.set_has_hero_logo(false);
            ui.set_hero_logo(Image::default());
            ui.set_has_previous_hero_backdrop(false);
            ui.set_previous_hero_backdrop(Image::default());
        }
        ui.set_active_slide(active_index as i32);
        ui.set_total_slides(slides.len().max(1) as i32);
        ui.set_hero_transition_id(self.hero_index as i32);
        ui.set_slide_indicators(ModelRc::new(VecModel::from(
            (0..slides.len())
                .map(|index| index == active_index)
                .collect::<Vec<_>>(),
        )));

        self.sync_page_properties(ui, !slides.is_empty());
        ui.set_status_text(self.home.status.clone().unwrap_or_default().into());
        ui.set_has_status(self.home.status.is_some());
        ui.set_selected_genre(
            self.genre_filter
                .as_ref()
                .filter(|(kind, _, _, _)| self.kind_for_page() == Some(*kind))
                .map(|(_, id, _, _)| id.to_string())
                .unwrap_or_default()
                .into(),
        );
        ui.set_genres(ModelRc::new(VecModel::from(self.genre_options())));
        ui.set_dark_mode(self.system_dark);
        ui.set_follows_system(self.follows_system);
        ui.set_active_page(self.active_page.clone().into());
    }

    fn sync_page_properties(&self, ui: &MainWindow, has_featured: bool) {
        let (title, description, empty_title, empty_description) = match self.active_page.as_str() {
            "Movies" => (
                "Movies",
                "Discover films from your Cozi catalog.",
                "No movies yet",
                "Movies will show here when they are available in your catalog.",
            ),
            "TV" => (
                "TV Series",
                "Explore series from your catalog.",
                "Nothing here yet",
                "This section will fill in as matching titles become available.",
            ),
            "Trending" => (
                "Trending",
                "Popular titles people are watching now.",
                "Nothing here yet",
                "This section will fill in as matching titles become available.",
            ),
            "Anime" => (
                "Anime",
                "Anime titles from connected providers.",
                "Nothing here yet",
                "This section will fill in as matching titles become available.",
            ),
            "Live" => (
                "Live",
                "Live streams will appear when a live provider is connected.",
                "Nothing here yet",
                "This section will fill in as matching titles become available.",
            ),
            "Sport" => (
                "Sport",
                "Sports events will appear when a sports provider is connected.",
                "Nothing here yet",
                "This section will fill in as matching titles become available.",
            ),
            "Favorites" => (
                "Favorites",
                "Your favorite titles will appear here.",
                "Nothing here yet",
                "This section will fill in as matching titles become available.",
            ),
            "News" => (
                "News",
                "News will appear when a news provider is connected.",
                "Nothing here yet",
                "This section will fill in as matching titles become available.",
            ),
            "Settings" => ("", "", "", ""),
            _ => (
                "",
                "",
                "Loading your home",
                "Your personalized shelves will appear here.",
            ),
        };
        let page_heading = if self.active_page == "Settings" {
            ""
        } else {
            title
        };
        ui.set_page_title(page_heading.into());
        ui.set_page_description(description.into());
        ui.set_empty_title(empty_title.into());
        ui.set_empty_description(empty_description.into());
        ui.set_heading_top(if has_featured { 28.0_f32 } else { 72.0_f32 }.into());
    }

    fn media_model(&mut self, item: &TitleSummary, featured: bool) -> MediaSummary {
        let poster = if featured {
            None
        } else {
            image_key(item, ImageKind::Poster, "w342").and_then(|key| self.images.get(&key))
        };
        let backdrop = if featured {
            image_key(item, ImageKind::Backdrop, "w1280").and_then(|key| self.images.get(&key))
        } else {
            None
        };
        let details = self.title_details.get(&item.id);
        let logo = if featured {
            details
                .and_then(|details| logo_image_key(details))
                .and_then(|key| self.images.get(&key))
        } else {
            None
        };
        let kind_label = match item.kind {
            MediaKind::Series => "Series",
            _ => "Movie",
        };
        let subtitle = match item.year {
            Some(year) => format!("{year}  ·  {kind_label}"),
            None => kind_label.to_string(),
        };
        let metadata = hero_metadata(item, details.map(Arc::as_ref));
        let overview = hero_overview(item, details.map(Arc::as_ref));

        let has_poster = poster.is_some();
        let has_logo = logo.is_some();
        MediaSummary {
            id: item.id.0.to_string().into(),
            title: item.title.clone().into(),
            subtitle: subtitle.into(),
            kind_label: kind_label.to_uppercase().into(),
            initials: item.title.chars().take(2).collect::<String>().into(),
            has_poster,
            poster: poster.unwrap_or_default(),
            backdrop: backdrop.unwrap_or_default(),
            logo: logo.unwrap_or_default(),
            has_logo,
            metadata: metadata.into(),
            overview: overview.into(),
        }
    }

    fn shelves_for_page(&self) -> Vec<Shelf> {
        if let Some((kind, _, _, result)) = self
            .genre_filter
            .as_ref()
            .filter(|(kind, _, _, _)| self.kind_for_page() == Some(*kind))
        {
            let _ = kind;
            return result.iter().map(|shelf| shelf.as_ref().clone()).collect();
        }

        self.home
            .shelves
            .iter()
            .filter_map(|shelf| match self.active_page.as_str() {
                "Movies" => filter_shelf(shelf, MediaKind::Movie),
                "TV" => filter_shelf(shelf, MediaKind::Series),
                "Trending" if shelf.key.0.contains("trending") => Some(shelf.clone()),
                "Anime" | "Live" | "Sport" | "Favorites" | "News" | "Settings" => None,
                _ => Some(shelf.clone()),
            })
            .collect()
    }

    fn genre_options(&self) -> Vec<GenreOption> {
        let genres: &[(&str, u32)] = match self.active_page.as_str() {
            "Movies" => &[
                ("Action", 28),
                ("Comedy", 35),
                ("Drama", 18),
                ("Horror", 27),
                ("Mystery", 9648),
                ("Sci-Fi", 878),
            ],
            "TV" => &[
                ("Action & Adventure", 10759),
                ("Comedy", 35),
                ("Drama", 18),
                ("Mystery", 9648),
                ("Sci-Fi & Fantasy", 10765),
            ],
            _ => return Vec::new(),
        };
        let mut options = vec![GenreOption {
            id: "all".into(),
            label: "All".into(),
            width: 50.0_f32.into(),
        }];
        options.extend(genres.iter().map(|(label, id)| GenreOption {
            id: id.to_string().into(),
            label: (*label).into(),
            width: (label.chars().count() as f32 * 7.0 + 24.0).max(50.0).into(),
        }));
        options
    }

    fn kind_for_page(&self) -> Option<MediaKind> {
        match self.active_page.as_str() {
            "Movies" => Some(MediaKind::Movie),
            "TV" => Some(MediaKind::Series),
            _ => None,
        }
    }

    fn select_genre(&mut self, genre: &str) {
        let Some(kind) = self.kind_for_page() else {
            self.genre_filter = None;
            return;
        };
        if genre == "all" {
            self.genre_filter = None;
            return;
        }
        let Ok(genre_id) = genre.parse::<u32>() else {
            tracing::warn!(%genre, "invalid genre ID from genre chip");
            return;
        };
        let request_id = self.next_request_id();
        self.genre_filter = Some((kind, genre_id, request_id, None));
        if let Err(error) = self.handle.send(Command::Discover {
            request_id,
            kind,
            genre_id,
        }) {
            tracing::warn!(%error, "could not send genre discovery request");
            self.genre_filter = None;
        }
    }

    fn request_details(&mut self, title_id: TitleId) {
        if title_id.0 <= 0
            || self.title_details.contains_key(&title_id)
            || !self.requested_details.insert(title_id)
        {
            return;
        }
        let request_id = self.next_request_id();
        if let Err(error) = self.handle.send(Command::LoadDetails {
            request_id,
            title_id,
        }) {
            self.requested_details.remove(&title_id);
            tracing::warn!(%error, "could not send title details request");
        }
    }

    fn refresh_home(&mut self) {
        let request_id = self.next_request_id();
        if let Err(error) = self.handle.send(Command::LoadHome { request_id }) {
            tracing::warn!(%error, "could not send home refresh request");
        }
    }

    fn request_image(&mut self, key: ImageKey) {
        if self.images.contains(&key) || !self.requested_images.insert(key.clone()) {
            return;
        }
        if let Err(error) = self.handle.send(Command::RequestImage {
            key: key.clone(),
            priority: 200,
        }) {
            self.requested_images.remove(&key);
            tracing::warn!(%error, ?key, "could not send image request");
        }
    }

    fn advance_hero(&mut self) -> bool {
        let shelves = self.shelves_for_page();
        let Some(shelf) = shelves.first() else {
            return true;
        };
        let slides: Vec<_> = shelf.items.iter().take(10).collect();
        if slides.len() < 2 {
            return true;
        }
        let current = self.hero_index % slides.len();
        let next = (current + 1) % slides.len();
        let next_key = image_key(slides[next], ImageKind::Backdrop, "w1280");
        if let Some(key) = next_key.as_ref()
            && !self.images.contains(key)
            && self.hero_retries < HERO_RETRY_LIMIT
        {
            self.request_image(key.clone());
            return false;
        }
        self.previous_hero_backdrop = image_key(slides[current], ImageKind::Backdrop, "w1280")
            .and_then(|key| self.images.get(&key));
        self.hero_index = self.hero_index.wrapping_add(1);
        self.transition_title = Some(slides[next].id);
        self.hero_transition_until = Some(Instant::now() + HERO_CROSSFADE_DURATION);
        true
    }

    fn finish_hero_transition(&mut self, now: Instant) -> bool {
        if self.hero_transition_until.is_some_and(|until| now >= until) {
            self.hero_transition_until = None;
            self.previous_hero_backdrop = None;
            self.transition_title = None;
            return true;
        }
        false
    }

    fn retain_active_hero_images(&mut self, slides: &[&TitleSummary], active_index: usize) {
        let mut hero_ids = HashSet::new();
        let mut hero_images = HashSet::new();
        if !slides.is_empty() {
            for index in [active_index, (active_index + 1) % slides.len()] {
                let item = slides[index];
                hero_ids.insert(item.id);
                if let Some(key) = image_key(item, ImageKind::Backdrop, "w1280") {
                    hero_images.insert(key);
                }
                if let Some(key) = self
                    .title_details
                    .get(&item.id)
                    .and_then(|details| logo_image_key(details))
                {
                    hero_images.insert(key);
                }
            }
        }
        self.title_details.retain(|id, _| hero_ids.contains(id));
        self.requested_details.retain(|id| hero_ids.contains(id));
        self.images.retain(|key| {
            !matches!(key.kind, ImageKind::Backdrop | ImageKind::Logo) || hero_images.contains(key)
        });
    }

    fn next_request_id(&mut self) -> RequestId {
        let request_id = RequestId(self.next_request_id);
        self.next_request_id = self.next_request_id.saturating_add(1);
        request_id
    }
}

#[derive(Default)]
struct ImageCache {
    images: HashMap<ImageKey, Image>,
    sizes: HashMap<ImageKey, usize>,
    order: VecDeque<ImageKey>,
    bytes: usize,
}

impl ImageCache {
    fn contains(&self, key: &ImageKey) -> bool {
        self.images.contains_key(key)
    }

    fn get(&mut self, key: &ImageKey) -> Option<Image> {
        let image = self.images.get(key)?.clone();
        self.order.retain(|cached| cached != key);
        self.order.push_back(key.clone());
        Some(image)
    }

    fn insert(&mut self, key: ImageKey, image: Image, byte_size: usize) {
        if byte_size > RENDER_IMAGE_CACHE_CAP_BYTES {
            tracing::warn!(byte_size, "image exceeds the UI image cache byte limit");
            return;
        }
        if let Some(previous_size) = self.sizes.remove(&key) {
            self.bytes -= previous_size;
            self.images.remove(&key);
            self.order.retain(|cached| cached != &key);
        }
        self.images.insert(key.clone(), image);
        self.sizes.insert(key.clone(), byte_size);
        self.order.push_back(key);
        self.bytes += byte_size;

        while self.bytes > RENDER_IMAGE_CACHE_CAP_BYTES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(size) = self.sizes.remove(&oldest) {
                self.images.remove(&oldest);
                self.bytes -= size;
            }
        }
    }

    fn retain(&mut self, mut keep: impl FnMut(&ImageKey) -> bool) {
        self.images.retain(|key, _| keep(key));
        self.sizes.retain(|key, _| keep(key));
        self.order.retain(|key| keep(key));
        self.bytes = self.sizes.values().sum();
    }
}

fn filter_shelf(shelf: &Shelf, kind: MediaKind) -> Option<Shelf> {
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
}

fn image_key(item: &TitleSummary, kind: ImageKind, size_bucket: &str) -> Option<ImageKey> {
    let path = match kind {
        ImageKind::Poster => item.poster_path.as_ref(),
        ImageKind::Backdrop => item.backdrop_path.as_ref(),
        _ => None,
    }?;
    Some(ImageKey {
        provider: item.primary_provider,
        path: path.clone(),
        kind,
        size_bucket: size_bucket.to_string(),
    })
}

fn logo_image_key(details: &TitleDetails) -> Option<ImageKey> {
    Some(ImageKey {
        provider: details.summary.primary_provider,
        path: details.logo_path.clone()?,
        kind: ImageKind::Logo,
        size_bucket: "w500".to_string(),
    })
}

fn hero_metadata(item: &TitleSummary, details: Option<&TitleDetails>) -> String {
    let mut metadata = Vec::new();
    if let Some(year) = item.year {
        metadata.push(year.to_string());
    }
    if let Some(details) = details {
        if !details.genres.is_empty() {
            metadata.push(
                details
                    .genres
                    .iter()
                    .take(2)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" / "),
            );
        }
        if let Some(runtime) = details.runtime_min {
            metadata.push(format!("{runtime} min"));
        }
        if let Some((source, value)) = details.external_ratings.first() {
            metadata.push(format!("{source} {value}"));
        }
    }
    if let Some(score) = item.vote_average {
        metadata.push(format!("★ {score:.1}"));
    }
    metadata.join("   ·   ")
}

fn hero_overview(item: &TitleSummary, details: Option<&TitleDetails>) -> String {
    if !item.overview.trim().is_empty() {
        return truncate_words(&item.overview, 190);
    }
    details
        .and_then(|details| details.tagline.as_deref())
        .filter(|tagline| !tagline.trim().is_empty())
        .unwrap_or("No description available.")
        .to_string()
}

fn truncate_words(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out = String::new();
    let mut last_space = None;
    for (index, ch) in text.chars().enumerate() {
        if index >= max_chars {
            break;
        }
        if ch.is_whitespace() {
            last_space = Some(out.len());
        }
        out.push(ch);
    }
    if let Some(index) = last_space {
        out.truncate(index);
    }
    format!(
        "{}…",
        out.trim_end_matches(|ch: char| ch.is_whitespace() || ch == ',' || ch == ';')
    )
}
