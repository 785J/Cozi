use std::rc::Rc;

use super::controller::AppState;
use cozi_ui::MainWindow;
use slint::{ComponentHandle, winit_030::WinitWindowAccessor};

pub(super) fn connect_window_events(
    ui: &MainWindow,
    controller: &Rc<std::cell::RefCell<AppState>>,
) {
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

pub(super) fn update_system_appearance(
    ui: &MainWindow,
    controller: &Rc<std::cell::RefCell<AppState>>,
) {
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

pub(super) fn update_system_appearance_from_winit(
    weak: &slint::Weak<MainWindow>,
    controller: &Rc<std::cell::RefCell<AppState>>,
) {
    let Some(ui) = weak.upgrade() else {
        return;
    };
    update_system_appearance(&ui, controller);
}

pub(super) fn with_native_window(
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
