//! Tray menu with owner-drawn sliders.
//!
//! Win32 menus close on any click and have no slider control. A WH_MSGFILTER hook runs
//! inside the menu's modal loop and handles clicks, drags, the wheel, and arrow keys
//! on settings items itself, so the menu stays open while they change.

use std::cell::Cell;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODT_MENU};
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_LEFT, VK_RIGHT};
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::w;

use crate::*;

// Slider layout at 96 DPI. The left inset lines the label up with the other items' text.
const SLIDER_WIDTH: i32 = 220;
const SLIDER_HEIGHT: i32 = 46;
const INSET_LEFT: i32 = 30;
const INSET_RIGHT: i32 = 16;

thread_local! {
    // The top menu and the Position submenu while the menu is open.
    static MENUS: Cell<(HMENU, HMENU)> = const { Cell::new((null_mut(), null_mut())) };

    // The slider being dragged and its screen rect.
    static DRAG: Cell<Option<(usize, RECT)>> = const { Cell::new(None) };
}

/// Shows the tray menu and returns the item that closed it. The menu runs its own
/// message loop, so this must not be called while APP is borrowed.
pub unsafe fn show(hwnd: HWND) -> usize {
    unsafe {
        let corners = CreatePopupMenu();
        for (i, name) in CORNERS.iter().enumerate() {
            AppendMenuW(corners, MF_STRING, MENU_CORNER + i, *name);
        }
        AppendMenuW(corners, MF_SEPARATOR, 0, null());
        AppendMenuW(
            corners,
            MF_STRING,
            MENU_NEXT_CORNER,
            w!("Next corner\tCtrl+Shift+F11"),
        );
        AppendMenuW(
            corners,
            MF_STRING,
            MENU_RESET_POSITION,
            w!("Reset position"),
        );

        let menu = CreatePopupMenu();
        AppendMenuW(menu, MF_STRING, MENU_TOGGLE, w!("Show FPS\tCtrl+Shift+F10"));
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_OWNERDRAW, SLIDER_SIZE, null());
        AppendMenuW(menu, MF_OWNERDRAW, SLIDER_OPACITY, null());
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_POPUP, corners as usize, w!("Position"));
        let moving = with_app(|app| app.moving).unwrap_or(false);
        let move_label = if moving {
            w!("Finish moving")
        } else {
            w!("Move overlay…")
        };
        AppendMenuW(menu, MF_STRING, MENU_MOVE, move_label);
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, MENU_QUIT, w!("Exit\tCtrl+Shift+F12"));

        MENUS.set((menu, corners));
        update_checks();
        let hook = SetWindowsHookExW(WH_MSGFILTER, Some(hook), null_mut(), GetCurrentThreadId());

        let mut cursor: POINT = zeroed();
        GetCursorPos(&mut cursor);
        SetForegroundWindow(hwnd);
        let flags = TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY;
        let choice = TrackPopupMenu(menu, flags, cursor.x, cursor.y, 0, hwnd, null());
        PostMessageW(hwnd, WM_NULL, 0, 0);

        UnhookWindowsHookEx(hook);
        MENUS.set((null_mut(), null_mut()));
        DRAG.set(None);
        DestroyMenu(menu);
        choice as usize
    }
}

fn is_slider(id: usize) -> bool {
    id == SLIDER_SIZE || id == SLIDER_OPACITY
}

// Items that apply without closing the menu.
fn stays_open(id: usize) -> bool {
    matches!(id, MENU_TOGGLE | MENU_NEXT_CORNER | MENU_RESET_POSITION)
        || (MENU_CORNER..MENU_CORNER + CORNERS.len()).contains(&id)
        || is_slider(id)
}

unsafe extern "system" fn hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if code == MSGF_MENU as i32 && handle(&*(lparam as *const MSG)) {
            return 1;
        }
        CallNextHookEx(null_mut(), code, wparam, lparam)
    }
}

/// Returns true if the message was handled and the menu should not see it.
unsafe fn handle(msg: &MSG) -> bool {
    unsafe {
        // A drag keeps going wherever the mouse moves, until the button comes up.
        if let Some((id, rect)) = DRAG.get() {
            match msg.message {
                WM_MOUSEMOVE => set_from_x(id, rect, msg.pt.x),
                WM_LBUTTONUP => DRAG.set(None),
                _ => return false,
            }
            return true;
        }

        match msg.message {
            WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MOUSEWHEEL => {
                let Some((id, rect)) = item_at(msg.pt) else {
                    return false;
                };
                if !stays_open(id) {
                    return false;
                }
                match msg.message {
                    WM_LBUTTONDOWN if is_slider(id) => {
                        DRAG.set(Some((id, rect)));
                        set_from_x(id, rect, msg.pt.x);
                    }
                    WM_MOUSEWHEEL if is_slider(id) => {
                        let notches = (msg.wParam >> 16) as i16 / WHEEL_DELTA as i16;
                        step(id, notches as i32);
                    }
                    WM_LBUTTONUP | WM_RBUTTONUP if !is_slider(id) => {
                        command(id);
                        refresh();
                    }
                    _ => {}
                }
                true
            }
            WM_KEYDOWN => {
                let (menu, _) = MENUS.get();
                let direction = match msg.wParam as u16 {
                    VK_LEFT => -1,
                    VK_RIGHT => 1,
                    _ => return false,
                };
                for id in [SLIDER_SIZE, SLIDER_OPACITY] {
                    if GetMenuState(menu, id as u32, MF_BYCOMMAND) & MF_HILITE != 0 {
                        step(id, direction);
                        return true;
                    }
                }
                false
            }
            _ => false,
        }
    }
}

/// The menu item under a screen point, with its screen rect.
unsafe fn item_at(pt: POINT) -> Option<(usize, RECT)> {
    unsafe {
        let window = WindowFromPoint(pt);
        let menu = SendMessageW(window, MN_GETHMENU, 0, 0) as HMENU;
        if menu.is_null() {
            return None;
        }
        let index = MenuItemFromPoint(null_mut(), menu, pt);
        if index < 0 {
            return None;
        }
        let mut rect: RECT = zeroed();
        GetMenuItemRect(null_mut(), menu, index as u32, &mut rect);
        Some((GetMenuItemID(menu, index) as usize, rect))
    }
}

fn set_from_x(id: usize, rect: RECT, x: i32) {
    let spec = slider_spec(id);
    let (x0, x1) = track(rect);
    let t = (x - x0) as f32 / (x1 - x0).max(1) as f32;
    let value = spec.min + (t.clamp(0.0, 1.0) * (spec.max - spec.min) as f32).round() as i32;
    if value != slider_value(id).0 {
        set_slider(id, value);
        refresh();
    }
}

fn step(id: usize, direction: i32) {
    set_slider(id, slider_value(id).0 + direction * slider_spec(id).step);
    refresh();
}

fn update_checks() {
    let (menu, corners) = MENUS.get();
    let Some((enabled, corner)) = with_app(|app| (app.enabled, app.corner)) else {
        return;
    };
    unsafe {
        CheckMenuItem(
            menu,
            MENU_TOGGLE as u32,
            MF_BYCOMMAND | if enabled { MF_CHECKED } else { MF_UNCHECKED },
        );
        let first = MENU_CORNER as u32;
        CheckMenuRadioItem(
            corners,
            first,
            first + 3,
            first + corner as u32,
            MF_BYCOMMAND,
        );
    }
}

/// Updates checkmarks and repaints every open menu window.
fn refresh() {
    update_checks();
    unsafe {
        let mut window = null_mut();
        loop {
            window = FindWindowExW(null_mut(), window, w!("#32768"), null());
            if window.is_null() {
                break;
            }
            InvalidateRect(window, null(), 0);
        }
    }
}

fn scale(v: i32) -> i32 {
    v * unsafe { GetDpiForSystem() } as i32 / 96
}

/// The slider track's horizontal span within an item rect.
fn track(rect: RECT) -> (i32, i32) {
    (
        rect.left + scale(INSET_LEFT),
        rect.right - scale(INSET_RIGHT),
    )
}

pub fn measure(item: &mut MEASUREITEMSTRUCT) {
    if item.CtlType == ODT_MENU && is_slider(item.itemID as usize) {
        item.itemWidth = scale(SLIDER_WIDTH) as u32;
        item.itemHeight = scale(SLIDER_HEIGHT) as u32;
    }
}

pub fn draw(item: &DRAWITEMSTRUCT) {
    let id = item.itemID as usize;
    if item.CtlType != ODT_MENU || !is_slider(id) {
        return;
    }
    let spec = slider_spec(id);
    let (value, text) = slider_value(id);
    let (dc, rc) = (item.hDC, item.rcItem);

    unsafe {
        FillRect(dc, &rc, GetSysColorBrush(COLOR_MENU));

        let mut metrics: NONCLIENTMETRICSW = zeroed();
        metrics.cbSize = size_of::<NONCLIENTMETRICSW>() as u32;
        SystemParametersInfoW(
            SPI_GETNONCLIENTMETRICS,
            metrics.cbSize,
            (&raw mut metrics).cast(),
            0,
        );
        let font = CreateFontIndirectW(&metrics.lfMenuFont);
        let old_font = SelectObject(dc, font);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, GetSysColor(COLOR_MENUTEXT));

        let (x0, x1) = track(rc);
        let mut label = RECT {
            left: x0,
            top: rc.top + scale(4),
            right: x1,
            bottom: rc.top + scale(24),
        };
        let flags = DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX;
        DrawTextW(dc, spec.label, -1, &mut label, flags | DT_LEFT);
        let value_text = etw::wide(&text);
        DrawTextW(dc, value_text.as_ptr(), -1, &mut label, flags | DT_RIGHT);

        // Windows 10 trackbar look: thin track, accent fill up to a pill-shaped thumb.
        let t = (value - spec.min) as f32 / (spec.max - spec.min) as f32;
        let thumb = x0 + (t * (x1 - x0) as f32).round() as i32;
        let cy = rc.top + scale(34);
        let accent = GetSysColor(COLOR_HIGHLIGHT);
        let fill = |l: i32, t: i32, r: i32, b: i32, color: COLORREF| {
            let brush = CreateSolidBrush(color);
            FillRect(
                dc,
                &RECT {
                    left: l,
                    top: t,
                    right: r,
                    bottom: b,
                },
                brush,
            );
            DeleteObject(brush);
        };
        let half = scale(1).max(1);
        fill(x0, cy - half, x1, cy + half, 0x0099_9999);
        fill(x0, cy - half, thumb, cy + half, accent);
        fill(
            thumb - scale(4),
            cy - scale(9),
            thumb + scale(4),
            cy + scale(9),
            accent,
        );

        SelectObject(dc, old_font);
        DeleteObject(font);
    }
}
