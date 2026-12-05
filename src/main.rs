#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod etw;
mod menu;
mod render;
mod settings;

use std::cell::RefCell;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Console::AllocConsole;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::{PCWSTR, w};

const TICK_MS: u32 = 250;

// After a settings change the overlay shows for this long, with a sample value if no game is running.
const PREVIEW: Duration = Duration::from_secs(2);
const PREVIEW_FPS: f64 = 144.0;

// Sizes and offsets are defined at 1080p and scale with the monitor height.
const REFERENCE_HEIGHT: f32 = 1080.0;
const DEFAULT_TEXT_PX: i32 = 32;
const DEFAULT_OFFSET_PX: f32 = 4.0;

// Registry values store offsets in units of 1/100000 of the monitor height.
const OFFSET_UNITS: f32 = 100_000.0;

// Clockwise from top right, the order the corner hotkey cycles through.
pub const CORNERS: [PCWSTR; 4] = [
    w!("Top right"),
    w!("Bottom right"),
    w!("Bottom left"),
    w!("Top left"),
];

// COLORREF is 0x00BBGGRR.
const GREEN: COLORREF = 0x0066_FF66;
const YELLOW: COLORREF = 0x0040_D7FF;
const RED: COLORREF = 0x0055_55FF;

const HOTKEY_TOGGLE: i32 = 1;
const HOTKEY_CORNER: i32 = 2;
const HOTKEY_QUIT: i32 = 3;

const WM_TRAY: u32 = WM_APP + 1;

pub const MENU_TOGGLE: usize = 1;
pub const MENU_NEXT_CORNER: usize = 2;
pub const MENU_QUIT: usize = 3;
pub const MENU_MOVE: usize = 4;
pub const MENU_RESET_POSITION: usize = 5;
pub const MENU_CORNER: usize = 200;
pub const SLIDER_SIZE: usize = 300;
pub const SLIDER_OPACITY: usize = 301;

pub struct SliderSpec {
    pub label: PCWSTR,
    pub min: i32,
    pub max: i32,
    pub step: i32,
}

pub fn slider_spec(id: usize) -> SliderSpec {
    match id {
        SLIDER_SIZE => SliderSpec {
            label: w!("Size"),
            min: 14,
            max: 86,
            step: 1,
        },
        _ => SliderSpec {
            label: w!("Opacity"),
            min: 20,
            max: 100,
            step: 5,
        },
    }
}

// Everything that affects the overlay's pixels or position. A change triggers a redraw.
#[derive(PartialEq)]
struct Drawn {
    text: String,
    color: COLORREF,
    monitor: (i32, i32, i32, i32),
    corner: usize,
    offset: (i32, i32),
    px: i32,
    opacity: u8,
    backdrop: bool,
}

pub struct App {
    hwnd: HWND,
    own_pid: u32,
    target: HWND,
    target_pid: u32,
    pub enabled: bool,
    pub corner: usize,

    // Distance from the corner's two edges, as a fraction of monitor height.
    offset: (f32, f32),

    // Text height at 1080p.
    pub text_px: i32,
    pub opacity: i32,

    // Move mode makes the overlay draggable. During a drag, `drag` holds the cursor's
    // offset from the window's top-left corner.
    pub moving: bool,
    drag: Option<POINT>,

    // Screen rects from the last draw, used to turn a drag into a new offset.
    text_rect: RECT,
    window_origin: POINT,

    shown: bool,
    drawn: Option<Drawn>,
    debug: bool,
    ticks: u32,
    preview_until: Option<Instant>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Runs `f` on the app state. Does nothing on reentrant calls, which happen when
/// a Win32 call inside `f` dispatches a message back to the window.
pub fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|app| app.try_borrow_mut().ok()?.as_mut().map(f))
}

fn main() {
    let debug = std::env::args().any(|a| a == "--debug");
    unsafe {
        if debug {
            AllocConsole();
        }
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let session = match etw::Session::start() {
        Ok(session) => session,
        Err(code) => {
            let hint = if code == ERROR_ACCESS_DENIED {
                "Run showfps as administrator, or add your user to the \"Performance Log Users\" group."
            } else {
                "Could not start the ETW trace session."
            };
            let msg = etw::wide(&format!("{hint}\n\nError code: {code}"));
            unsafe { MessageBoxW(null_mut(), msg.as_ptr(), w!("showfps"), MB_ICONERROR) };
            return;
        }
    };

    unsafe {
        let instance = GetModuleHandleW(null());
        let class = w!("showfps_overlay");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: instance,
            lpszClassName: class,
            style: CS_DBLCLKS,
            ..zeroed()
        };
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            ex_style(false),
            class,
            w!("showfps"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );

        let offset = |name| {
            settings::load(name).map_or(DEFAULT_OFFSET_PX / REFERENCE_HEIGHT, |v| {
                v as f32 / OFFSET_UNITS
            })
        };
        APP.with(|app| {
            *app.borrow_mut() = Some(App {
                hwnd,
                own_pid: GetCurrentProcessId(),
                target: null_mut(),
                target_pid: 0,
                enabled: true,
                corner: settings::load(w!("corner")).map_or(0, |c| c as usize % CORNERS.len()),
                offset: (offset(w!("offset_x")), offset(w!("offset_y"))),
                text_px: load_slider(SLIDER_SIZE, w!("text_px"), DEFAULT_TEXT_PX),
                opacity: load_slider(SLIDER_OPACITY, w!("opacity"), 100),
                moving: false,
                drag: None,
                text_rect: zeroed(),
                window_origin: zeroed(),
                shown: false,
                drawn: None,
                debug,
                ticks: 0,
                preview_until: None,
            })
        });

        let mods = MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT;
        RegisterHotKey(hwnd, HOTKEY_TOGGLE, mods, VK_F10 as u32);
        RegisterHotKey(hwnd, HOTKEY_CORNER, mods, VK_F11 as u32);
        RegisterHotKey(hwnd, HOTKEY_QUIT, mods, VK_F12 as u32);

        let tray = tray_icon(hwnd, instance);
        Shell_NotifyIconW(NIM_ADD, &tray);
        SetTimer(hwnd, 1, TICK_MS, None);

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        Shell_NotifyIconW(NIM_DELETE, &tray);
    }
    drop(session);
}

fn load_slider(id: usize, name: PCWSTR, default: i32) -> i32 {
    let spec = slider_spec(id);
    settings::load(name).map_or(default, |v| (v as i32).clamp(spec.min, spec.max))
}

/// Click-through and non-activating normally; draggable and focusable in move mode.
fn ex_style(moving: bool) -> u32 {
    let base = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
    if moving {
        base
    } else {
        base | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE
    }
}

fn tray_icon(hwnd: HWND, instance: HINSTANCE) -> NOTIFYICONDATAW {
    let mut data: NOTIFYICONDATAW = unsafe { zeroed() };
    data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = hwnd;
    data.uID = 1;
    data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    data.uCallbackMessage = WM_TRAY;

    // Resource 1 is the app icon from assets/showfps.rc.
    data.hIcon = unsafe {
        let (cx, cy) = (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON));
        LoadImageW(instance, 1 as PCWSTR, IMAGE_ICON, cx, cy, LR_DEFAULTCOLOR)
    };
    let tip = etw::wide("showfps");
    data.szTip[..tip.len()].copy_from_slice(&tip);
    data
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let moving = with_app(|app| app.moving).unwrap_or(false);
    match msg {
        WM_TIMER => _ = with_app(tick),
        WM_HOTKEY => match wparam as i32 {
            HOTKEY_TOGGLE => command(MENU_TOGGLE),
            HOTKEY_CORNER => command(MENU_NEXT_CORNER),
            HOTKEY_QUIT => command(MENU_QUIT),
            _ => {}
        },
        WM_TRAY if matches!(lparam as u32, WM_RBUTTONUP | WM_LBUTTONUP) => {
            let choice = unsafe { menu::show(hwnd) };
            command(choice);
        }
        WM_MEASUREITEM => unsafe { menu::measure(&mut *(lparam as *mut _)) },
        WM_DRAWITEM => unsafe { menu::draw(&*(lparam as *const _)) },

        // Move mode drags with mouse capture. A title-bar drag would stop at the screen's top edge.
        WM_SETCURSOR if moving => unsafe {
            SetCursor(LoadCursorW(null_mut(), IDC_SIZEALL));
            return 1;
        },
        WM_LBUTTONDOWN if moving => _ = with_app(start_drag),
        WM_MOUSEMOVE => _ = with_app(drag),
        WM_LBUTTONUP | WM_CAPTURECHANGED => _ = with_app(finish_drag),
        WM_KEYDOWN if moving => _ = with_app(|app| move_key(app, wparam as u16)),
        WM_LBUTTONDBLCLK | WM_RBUTTONUP if moving => _ = with_app(|app| set_moving(app, false)),
        WM_ACTIVATE if moving && (wparam & 0xFFFF) as u32 == WA_INACTIVE => {
            _ = with_app(|app| set_moving(app, false));
        }

        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
    0
}

pub fn command(id: usize) {
    with_app(|app| {
        let preview = match id {
            MENU_TOGGLE => {
                app.enabled = !app.enabled;
                app.enabled
            }
            MENU_QUIT => {
                unsafe { DestroyWindow(app.hwnd) };
                false
            }
            MENU_MOVE => {
                set_moving(app, !app.moving);
                false
            }
            MENU_NEXT_CORNER => {
                app.corner = (app.corner + 1) % CORNERS.len();
                settings::save(w!("corner"), app.corner as u32);
                true
            }
            MENU_RESET_POSITION => {
                app.corner = 0;
                let offset = DEFAULT_OFFSET_PX / REFERENCE_HEIGHT;
                save_position(app, offset, offset);
                true
            }
            _ if (MENU_CORNER..MENU_CORNER + CORNERS.len()).contains(&id) => {
                app.corner = id - MENU_CORNER;
                settings::save(w!("corner"), app.corner as u32);
                true
            }
            _ => false,
        };
        if preview {
            app.preview_until = Some(Instant::now() + PREVIEW);
        }
        tick(app);
    });
}

/// Current value of a slider and its display text.
pub fn slider_value(id: usize) -> (i32, String) {
    with_app(|app| match id {
        SLIDER_SIZE => {
            let height = monitor_height(monitor_rect(app.target));
            (
                app.text_px,
                format!("{} px", scaled(app.text_px as f32, height)),
            )
        }
        _ => (app.opacity, format!("{}%", app.opacity)),
    })
    .unwrap_or_default()
}

pub fn set_slider(id: usize, value: i32) {
    let spec = slider_spec(id);
    let value = value.clamp(spec.min, spec.max);
    with_app(|app| {
        match id {
            SLIDER_SIZE => {
                app.text_px = value;
                settings::save(w!("text_px"), value as u32);
            }
            _ => {
                app.opacity = value;
                settings::save(w!("opacity"), value as u32);
            }
        }
        app.preview_until = Some(Instant::now() + PREVIEW);
        tick(app);
    });
}

fn set_moving(app: &mut App, on: bool) {
    app.moving = on;
    unsafe { SetWindowLongPtrW(app.hwnd, GWL_EXSTYLE, ex_style(on) as isize) };
    if !on {
        finish_drag(app);
        app.preview_until = Some(Instant::now() + PREVIEW);
    }
    tick(app);
    if on {
        // Focus lets arrow keys nudge the overlay, and losing focus ends move mode.
        unsafe { SetForegroundWindow(app.hwnd) };
    }
}

fn start_drag(app: &mut App) {
    let mut cursor: POINT = unsafe { zeroed() };
    unsafe {
        GetCursorPos(&mut cursor);
        SetCapture(app.hwnd);
    }
    app.drag = Some(POINT {
        x: cursor.x - app.window_origin.x,
        y: cursor.y - app.window_origin.y,
    });
}

/// Moves the window with the cursor. The window may go partly off-screen;
/// `place_text` keeps the text itself on the monitor when the drag ends.
fn drag(app: &mut App) {
    let Some(grab) = app.drag else { return };
    let mut cursor: POINT = unsafe { zeroed() };
    unsafe {
        GetCursorPos(&mut cursor);
        let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
        SetWindowPos(
            app.hwnd,
            null_mut(),
            cursor.x - grab.x,
            cursor.y - grab.y,
            0,
            0,
            flags,
        );
    }
}

fn finish_drag(app: &mut App) {
    if app.drag.take().is_none() {
        return;
    }
    unsafe { ReleaseCapture() };
    let mut window: RECT = unsafe { zeroed() };
    unsafe { GetWindowRect(app.hwnd, &mut window) };
    let (dx, dy) = (
        window.left - app.window_origin.x,
        window.top - app.window_origin.y,
    );
    place_text(app, offset_rect(app.text_rect, dx, dy));
}

/// Arrow keys nudge by 1 px, or 10 px with Shift. Enter or Escape ends move mode.
fn move_key(app: &mut App, key: u16) {
    let step = if unsafe { GetKeyState(VK_SHIFT as i32) } < 0 {
        10
    } else {
        1
    };
    let (dx, dy) = match key {
        VK_LEFT => (-step, 0),
        VK_RIGHT => (step, 0),
        VK_UP => (0, -step),
        VK_DOWN => (0, step),
        VK_RETURN | VK_ESCAPE => return set_moving(app, false),
        _ => return,
    };
    place_text(app, offset_rect(app.text_rect, dx, dy));
}

/// Saves the position that puts the text at `rect`, anchored to the nearest corner.
fn place_text(app: &mut App, rect: RECT) {
    let monitor = unsafe {
        let handle = MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(handle, &mut info);
        info.rcMonitor
    };
    let right = rect.left + rect.right > monitor.left + monitor.right;
    let bottom = rect.top + rect.bottom > monitor.top + monitor.bottom;
    app.corner = match (right, bottom) {
        (true, false) => 0,
        (true, true) => 1,
        (false, true) => 2,
        (false, false) => 3,
    };
    settings::save(w!("corner"), app.corner as u32);

    let x = if right {
        monitor.right - rect.right
    } else {
        rect.left - monitor.left
    };
    let y = if bottom {
        monitor.bottom - rect.bottom
    } else {
        rect.top - monitor.top
    };
    let height = monitor_height(monitor) as f32;
    save_position(app, x.max(0) as f32 / height, y.max(0) as f32 / height);

    // Redraw even if the clamped offset is unchanged, to pull the window back from where the drag left it.
    app.drawn = None;
    tick(app);
}

fn save_position(app: &mut App, x: f32, y: f32) {
    app.offset = (x, y);
    settings::save(w!("offset_x"), (x * OFFSET_UNITS).round() as u32);
    settings::save(w!("offset_y"), (y * OFFSET_UNITS).round() as u32);
}

fn tick(app: &mut App) {
    unsafe {
        let foreground = GetForegroundWindow();
        let mut pid = 0;
        GetWindowThreadProcessId(foreground, &mut pid);

        // Our tray menu and move mode take focus; keep tracking the game meanwhile.
        if pid != 0 && pid != app.own_pid {
            app.target = foreground;
            app.target_pid = pid;
        }

        app.ticks += 1;
        if app.debug && app.ticks.is_multiple_of(1000 / TICK_MS) {
            println!(
                "pid {:>6}  fps {:>7.1?}  streams {:x?}",
                app.target_pid,
                etw::fps(app.target_pid),
                etw::debug_streams(app.target_pid)
            );
        }

        // The cursor owns the window position during a drag.
        if app.drag.is_some() {
            return;
        }

        // A preview shows the overlay even with no game running, so changes are visible.
        let live = etw::fps(app.target_pid);
        let previewing = app.moving || app.preview_until.is_some_and(|t| Instant::now() < t);
        let fps = if app.enabled { live } else { None };
        let Some(fps) = fps.or(previewing.then(|| live.unwrap_or(PREVIEW_FPS))) else {
            if app.shown {
                ShowWindow(app.hwnd, SW_HIDE);
                app.shown = false;
                app.drawn = None;
            }
            return;
        };

        let monitor = monitor_rect(app.target);
        let height = monitor_height(monitor);
        let drawn = Drawn {
            text: format!("{}", fps.round() as u32),
            color: match fps {
                f if f >= 60.0 => GREEN,
                f if f >= 30.0 => YELLOW,
                _ => RED,
            },
            monitor: (monitor.left, monitor.top, monitor.right, monitor.bottom),
            corner: app.corner,
            offset: (
                (app.offset.0 * height as f32).round() as i32,
                (app.offset.1 * height as f32).round() as i32,
            ),
            px: scaled(app.text_px as f32, height),
            opacity: (app.opacity * 255 / 100) as u8,
            backdrop: app.moving,
        };

        if app.drawn.as_ref() != Some(&drawn) {
            let style = render::Style {
                px: drawn.px,
                color: drawn.color,
                opacity: drawn.opacity,
                backdrop: drawn.backdrop,
            };
            let (corner, (ox, oy)) = (drawn.corner, drawn.offset);
            app.text_rect = render::draw(app.hwnd, &drawn.text, &style, |w, h| {
                let x = if corner < 2 {
                    monitor.right - ox - w
                } else {
                    monitor.left + ox
                };
                let y = if corner == 0 || corner == 3 {
                    monitor.top + oy
                } else {
                    monitor.bottom - oy - h
                };
                (x, y)
            });
            let mut window: RECT = zeroed();
            GetWindowRect(app.hwnd, &mut window);
            app.window_origin = POINT {
                x: window.left,
                y: window.top,
            };
            app.drawn = Some(drawn);
        }

        // Games and other topmost windows can bury the overlay, so reassert z-order every tick.
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW;
        SetWindowPos(app.hwnd, HWND_TOPMOST, 0, 0, 0, 0, flags);
        app.shown = true;
    }
}

fn scaled(px_at_1080: f32, height: i32) -> i32 {
    (px_at_1080 * height as f32 / REFERENCE_HEIGHT).round() as i32
}

fn offset_rect(r: RECT, dx: i32, dy: i32) -> RECT {
    RECT {
        left: r.left + dx,
        top: r.top + dy,
        right: r.right + dx,
        bottom: r.bottom + dy,
    }
}

fn monitor_height(r: RECT) -> i32 {
    r.bottom - r.top
}

fn monitor_rect(hwnd: HWND) -> RECT {
    unsafe {
        let mut monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL);
        if monitor.is_null() {
            monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        }
        let mut info: MONITORINFO = zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(monitor, &mut info);
        info.rcMonitor
    }
}
