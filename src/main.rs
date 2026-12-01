#![windows_subsystem = "windows"]

mod capture;
mod monitors;

use capture::ScreenCapturer;
use monitors::{enumerate_monitors, pick_default_target, MonitorInfo};
use std::cell::RefCell;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyMenu, DestroyWindow, DispatchMessageW, GetClientRect, GetCursorPos, GetMessageW,
    GetWindowLongW, GetWindowRect, KillTimer, LoadCursorW, LoadIconW, PostQuitMessage,
    RegisterClassW,
    SendMessageW, SetForegroundWindow, SetLayeredWindowAttributes, SetTimer, SetWindowLongW,
    SetWindowPos, TrackPopupMenu, TranslateMessage, CS_DBLCLKS, CW_USEDEFAULT, GWL_EXSTYLE, HICON,
    HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT,
    HTTOPRIGHT, HWND_TOPMOST, IDC_ARROW, IDI_APPLICATION, LR_DEFAULTCOLOR, LWA_ALPHA, MF_CHECKED, MF_POPUP,
    MF_SEPARATOR, MF_STRING, MSG, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, TPM_RETURNCMD, WM_COMMAND, WM_CREATE, WM_DESTROY, WM_ERASEBKGND,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEWHEEL, WM_NCHITTEST, WM_NCLBUTTONDOWN,
    WM_PAINT, WM_RBUTTONUP, WM_SIZING, WM_TIMER, WM_USER, WMSZ_BOTTOM, WMSZ_BOTTOMLEFT,
    WMSZ_BOTTOMRIGHT, WMSZ_LEFT, WMSZ_RIGHT, WMSZ_TOP, WMSZ_TOPLEFT, WMSZ_TOPRIGHT, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE,
};

const TIMER_CAPTURE: usize = 1;
const TIMER_ALT_CHECK: usize = 2;
const CAPTURE_INTERVAL_ACTIVE_MS: u32 = 66; // ~15 FPS: smooth preview without mouse/DWM lag
const CAPTURE_INTERVAL_IDLE_MS: u32 = 1000; // 1 FPS when cursor is elsewhere
const ALT_CHECK_INTERVAL_MS: u32 = 40;

const WM_TRAYICON: u32 = WM_USER + 1;
const TRAY_ICON_ID: u32 = 1;

const ID_MONITOR_BASE: u32 = 1000;
const ID_OPACITY_100: u32 = 2001;
const ID_OPACITY_85: u32 = 2002;
const ID_OPACITY_70: u32 = 2003;
const ID_OPACITY_50: u32 = 2004;
const ID_OPACITY_30: u32 = 2005;
const ID_REFRESH_MONITORS: u32 = 3001;
const ID_TOGGLE_PAUSE: u32 = 3002;
const ID_EXIT: u32 = 3003;

const MIN_WIDTH: i32 = 160;
const RESIZE_BORDER: i32 = 8;

struct AppState {
    monitors: Vec<MonitorInfo>,
    target_idx: usize,
    capturer: ScreenCapturer,
    opacity: u8,
    alt_held: bool,
    paused: bool,
    cursor_on_target: bool,
    fullscreen_saved_rect: Option<RECT>,
}

impl AppState {
    fn new() -> Self {
        let monitors = enumerate_monitors();
        let target_idx = pick_default_target(&monitors);
        Self {
            monitors,
            target_idx,
            capturer: ScreenCapturer::new(),
            opacity: 230, // ~90%
            alt_held: false,
            paused: false,
            cursor_on_target: false,
            fullscreen_saved_rect: None,
        }
    }

    fn current_monitor(&self) -> Option<&MonitorInfo> {
        self.monitors.get(self.target_idx).or_else(|| self.monitors.first())
    }

    fn refresh_monitors(&mut self) {
        let prev_label = self.current_monitor().map(|m| m.label.clone());
        self.monitors = enumerate_monitors();
        if let Some(label) = prev_label {
            if let Some(pos) = self.monitors.iter().position(|m| m.label == label) {
                self.target_idx = pos;
                return;
            }
        }
        self.target_idx = pick_default_target(&self.monitors);
    }
}

thread_local! {
    static STATE: RefCell<Option<AppState>> = const { RefCell::new(None) };
}

fn get_x_lparam(lparam: LPARAM) -> i32 {
    (lparam.0 & 0xFFFF) as i16 as i32
}

fn get_y_lparam(lparam: LPARAM) -> i32 {
    ((lparam.0 >> 16) & 0xFFFF) as i16 as i32
}

fn set_window_opacity(hwnd: HWND, opacity: u8) {
    unsafe {
        let _ = SetLayeredWindowAttributes(hwnd, None, opacity, LWA_ALPHA);
    }
}

fn set_click_through(hwnd: HWND, click_through: bool) {
    unsafe {
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE);
        let transparent_flag = WS_EX_TRANSPARENT.0 as i32;
        let new_style = if click_through {
            ex_style | transparent_flag
        } else {
            ex_style & !transparent_flag
        };
        if new_style != ex_style {
            SetWindowLongW(hwnd, GWL_EXSTYLE, new_style);
        }
    }
}

fn apply_aspect_ratio_to_window(hwnd: HWND, aspect: f64) {
    unsafe {
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_ok() {
            let w = (rect.right - rect.left).max(MIN_WIDTH);
            let h = ((w as f64) / aspect).round() as i32;
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                w,
                h.max(90),
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
}

fn toggle_fullscreen_preview(hwnd: HWND) {
    let mut action: Option<(RECT, u8, bool)> = None;
    STATE.with(|s| {
        if let Some(state) = s.borrow_mut().as_mut() {
            if let Some(saved) = state.fullscreen_saved_rect.take() {
                action = Some((saved, state.opacity, false));
            } else {
                let mut cur = RECT::default();
                unsafe {
                    let _ = GetWindowRect(hwnd, &mut cur);
                }
                let host = state
                    .monitors
                    .iter()
                    .find(|m| m.is_primary)
                    .or_else(|| state.monitors.first())
                    .map(|m| m.rect)
                    .unwrap_or(RECT {
                        left: 0,
                        top: 0,
                        right: 1920,
                        bottom: 1080,
                    });
                state.fullscreen_saved_rect = Some(cur);
                action = Some((host, 255, true));
            }
        }
    });

    if let Some((r, opacity, entering_fs)) = action {
        if entering_fs {
            unsafe {
                let _ = KillTimer(hwnd, TIMER_CAPTURE);
            }
        }
        let h = if entering_fs {
            (r.bottom - r.top - 1).max(100)
        } else {
            r.bottom - r.top
        };
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                r.left,
                r.top,
                r.right - r.left,
                h,
                SWP_NOACTIVATE,
            );
        }
        set_window_opacity(hwnd, opacity);
        if entering_fs {
            // Allow double-click anywhere (with or without Alt) to close/shrink back to mini
            set_click_through(hwnd, false);
            // Take ONE pre-scaled static snapshot after resizing so WM_PAINT is pure 1:1 BitBlt
            capture_frame_inner(hwnd, true);
        } else {
            let is_alt = unsafe { GetAsyncKeyState(VK_MENU.0 as i32) < 0 };
            set_click_through(hwnd, !is_alt);
            unsafe {
                let _ = SetTimer(hwnd, TIMER_CAPTURE, CAPTURE_INTERVAL_ACTIVE_MS, None);
            }
            capture_frame(hwnd);
        }
    }
}

fn load_app_icon() -> HICON {
    const ICON_PNG: &[u8] = include_bytes!("../assets/icon_32.png");
    unsafe {
        CreateIconFromResourceEx(ICON_PNG, true, 0x00030000, 32, 32, LR_DEFAULTCOLOR)
            .unwrap_or_else(|_| LoadIconW(None, IDI_APPLICATION).unwrap_or_default())
    }
}

fn add_tray_icon(hwnd: HWND) {
    unsafe {
        let mut nid = NOTIFYICONDATAW::default();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = TRAY_ICON_ID;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAYICON;
        nid.hIcon = load_app_icon();

        let tip: Vec<u16> = "Monitor Mini Widget (Tahan Alt untuk geser/resize)"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let copy_len = tip.len().min(nid.szTip.len());
        nid.szTip[..copy_len].copy_from_slice(&tip[..copy_len]);

        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
    }
}

fn remove_tray_icon(hwnd: HWND) {
    unsafe {
        let mut nid = NOTIFYICONDATAW::default();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = TRAY_ICON_ID;
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

fn show_context_menu(hwnd: HWND) {
    unsafe {
        let menu = match CreatePopupMenu() {
            Ok(m) => m,
            Err(_) => return,
        };
        let opacity_menu = match CreatePopupMenu() {
            Ok(m) => m,
            Err(_) => {
                let _ = DestroyMenu(menu);
                return;
            }
        };

        STATE.with(|s| {
            if let Some(state) = s.borrow().as_ref() {
                for (i, mon) in state.monitors.iter().enumerate() {
                    let mut flags = MF_STRING;
                    if i == state.target_idx {
                        flags |= MF_CHECKED;
                    }
                    let wide: Vec<u16> = mon
                        .label
                        .encode_utf16()
                        .chain(std::iter::once(0))
                        .collect();
                    let _ = AppendMenuW(
                        menu,
                        flags,
                        (ID_MONITOR_BASE as usize) + i,
                        PCWSTR(wide.as_ptr()),
                    );
                }

                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);

                let opacity_presets = [
                    (ID_OPACITY_100, "100%", 255u8),
                    (ID_OPACITY_85, "85%", 217u8),
                    (ID_OPACITY_70, "70%", 179u8),
                    (ID_OPACITY_50, "50%", 128u8),
                    (ID_OPACITY_30, "30%", 77u8),
                ];
                for (id, label, val) in opacity_presets {
                    let mut flags = MF_STRING;
                    if (state.opacity as i16 - val as i16).abs() <= 10 {
                        flags |= MF_CHECKED;
                    }
                    let wide: Vec<u16> = label.encode_utf16().chain(std::iter::once(0)).collect();
                    let _ = AppendMenuW(opacity_menu, flags, id as usize, PCWSTR(wide.as_ptr()));
                }
                let _ = AppendMenuW(menu, MF_POPUP, opacity_menu.0 as usize, w!("Opacity"));

                let _ = AppendMenuW(menu, MF_STRING, ID_REFRESH_MONITORS as usize, w!("Refresh Monitor"));

                let pause_label = if state.paused {
                    w!("Resume Mirror")
                } else {
                    w!("Pause Mirror")
                };
                let _ = AppendMenuW(menu, MF_STRING, ID_TOGGLE_PAUSE as usize, pause_label);
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
                let _ = AppendMenuW(menu, MF_STRING, ID_EXIT as usize, w!("Keluar"));
            }
        });

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );

        let _ = DestroyMenu(menu);

        if cmd.0 != 0 {
            handle_menu_command(hwnd, cmd.0 as u32);
        }
    }
}

fn handle_menu_command(hwnd: HWND, cmd_id: u32) {
    match cmd_id {
        id if (ID_MONITOR_BASE..ID_MONITOR_BASE + 32).contains(&id) => {
            let idx = (id - ID_MONITOR_BASE) as usize;
            let mut new_aspect = None;
            STATE.with(|s| {
                if let Some(state) = s.borrow_mut().as_mut() {
                    if idx < state.monitors.len() {
                        state.target_idx = idx;
                        new_aspect = Some(state.monitors[idx].aspect_ratio());
                    }
                }
            });
            if let Some(aspect) = new_aspect {
                apply_aspect_ratio_to_window(hwnd, aspect);
            }
        }
        ID_OPACITY_100 => update_opacity(hwnd, 255),
        ID_OPACITY_85 => update_opacity(hwnd, 217),
        ID_OPACITY_70 => update_opacity(hwnd, 179),
        ID_OPACITY_50 => update_opacity(hwnd, 128),
        ID_OPACITY_30 => update_opacity(hwnd, 77),
        ID_REFRESH_MONITORS => {
            let mut new_aspect = None;
            STATE.with(|s| {
                if let Some(state) = s.borrow_mut().as_mut() {
                    state.refresh_monitors();
                    new_aspect = state.current_monitor().map(|m| m.aspect_ratio());
                }
            });
            if let Some(aspect) = new_aspect {
                apply_aspect_ratio_to_window(hwnd, aspect);
            }
        }
        ID_TOGGLE_PAUSE => {
            STATE.with(|s| {
                if let Some(state) = s.borrow_mut().as_mut() {
                    state.paused = !state.paused;
                }
            });
        }
        ID_EXIT => unsafe {
            let _ = DestroyWindow(hwnd);
        },
        _ => {}
    }
}

fn update_opacity(hwnd: HWND, value: u8) {
    STATE.with(|s| {
        if let Some(state) = s.borrow_mut().as_mut() {
            state.opacity = value;
        }
    });
    set_window_opacity(hwnd, value);
}

fn capture_frame(hwnd: HWND) {
    capture_frame_inner(hwnd, false);
}

fn capture_frame_inner(hwnd: HWND, force: bool) {
    unsafe {
        let mut should_paint = false;
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let dst_w = client.right - client.left;
        let dst_h = client.bottom - client.top;

        STATE.with(|s| {
            if let Some(state) = s.borrow_mut().as_mut() {
                if force || (!state.paused && state.fullscreen_saved_rect.is_none()) {
                    if let Some(mon) = state.current_monitor().cloned() {
                        state.capturer.capture(mon.rect, dst_w, dst_h);
                        should_paint = true;
                    }
                }
            }
        });

        if should_paint {
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
}

fn is_cursor_on_rect(rect: RECT) -> bool {
    unsafe {
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_ok() {
            return pt.x >= rect.left && pt.x < rect.right && pt.y >= rect.top && pt.y < rect.bottom;
        }
    }
    false
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CREATE => {
            add_tray_icon(hwnd);
            let on_target = STATE.with(|s| {
                s.borrow_mut()
                    .as_mut()
                    .map(|st| {
                        let active = st
                            .current_monitor()
                            .map(|m| is_cursor_on_rect(m.rect))
                            .unwrap_or(false);
                        st.cursor_on_target = active;
                        active
                    })
                    .unwrap_or(false)
            });
            let interval = if on_target {
                CAPTURE_INTERVAL_ACTIVE_MS
            } else {
                CAPTURE_INTERVAL_IDLE_MS
            };
            SetTimer(hwnd, TIMER_CAPTURE, interval, None);
            SetTimer(hwnd, TIMER_ALT_CHECK, ALT_CHECK_INTERVAL_MS, None);
            capture_frame(hwnd);
            LRESULT(0)
        }
        WM_TIMER => {
            match wparam.0 {
                TIMER_CAPTURE => {
                    capture_frame(hwnd);
                }
                TIMER_ALT_CHECK => {
                    let is_alt = GetAsyncKeyState(VK_MENU.0 as i32) < 0;
                    let mut alt_changed = false;
                    let mut rate_changed_to: Option<bool> = None;

                    STATE.with(|s| {
                        if let Some(state) = s.borrow_mut().as_mut() {
                            if state.alt_held != is_alt {
                                state.alt_held = is_alt;
                                alt_changed = true;
                            }
                            let on_target = state
                                .current_monitor()
                                .map(|m| is_cursor_on_rect(m.rect))
                                .unwrap_or(false)
                                || state.fullscreen_saved_rect.is_some();
                            if state.cursor_on_target != on_target {
                                state.cursor_on_target = on_target;
                                rate_changed_to = Some(on_target);
                            }
                        }
                    });

                    if alt_changed {
                        let is_fs = STATE.with(|s| {
                            s.borrow()
                                .as_ref()
                                .map(|st| st.fullscreen_saved_rect.is_some())
                                .unwrap_or(false)
                        });
                        if !is_fs {
                            set_click_through(hwnd, !is_alt);
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    if let Some(active) = rate_changed_to {
                        let is_fs = STATE.with(|s| {
                            s.borrow()
                                .as_ref()
                                .map(|st| st.fullscreen_saved_rect.is_some())
                                .unwrap_or(false)
                        });
                        if !is_fs {
                            let interval = if active {
                                CAPTURE_INTERVAL_ACTIVE_MS
                            } else {
                                CAPTURE_INTERVAL_IDLE_MS
                            };
                            SetTimer(hwnd, TIMER_CAPTURE, interval, None);
                            if active {
                                capture_frame(hwnd);
                            }
                        }
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            let dst_w = client.right - client.left;
            let dst_h = client.bottom - client.top;

            STATE.with(|s| {
                if let Some(state) = s.borrow().as_ref() {
                    state.capturer.paint(hdc, dst_w, dst_h, state.alt_held);
                }
            });

            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_NCHITTEST => {
            let is_fs = STATE.with(|s| {
                s.borrow()
                    .as_ref()
                    .map(|st| st.fullscreen_saved_rect.is_some())
                    .unwrap_or(false)
            });
            if is_fs {
                return LRESULT(HTCLIENT as isize);
            }
            let mut win_rect = RECT::default();
            if GetWindowRect(hwnd, &mut win_rect).is_ok() {
                let x = get_x_lparam(lparam);
                let y = get_y_lparam(lparam);

                let left = x < win_rect.left + RESIZE_BORDER;
                let right = x >= win_rect.right - RESIZE_BORDER;
                let top = y < win_rect.top + RESIZE_BORDER;
                let bottom = y >= win_rect.bottom - RESIZE_BORDER;

                let hit = match (left, right, top, bottom) {
                    (true, _, true, _) => HTTOPLEFT,
                    (_, true, true, _) => HTTOPRIGHT,
                    (true, _, _, true) => HTBOTTOMLEFT,
                    (_, true, _, true) => HTBOTTOMRIGHT,
                    (true, _, _, _) => HTLEFT,
                    (_, true, _, _) => HTRIGHT,
                    (_, _, true, _) => HTTOP,
                    (_, _, _, true) => HTBOTTOM,
                    _ => HTCLIENT,
                };
                return LRESULT(hit as isize);
            }
            LRESULT(HTCLIENT as isize)
        }
        WM_LBUTTONDBLCLK => {
            toggle_fullscreen_preview(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let is_fs = STATE.with(|s| {
                s.borrow()
                    .as_ref()
                    .map(|st| st.fullscreen_saved_rect.is_some())
                    .unwrap_or(false)
            });
            if !is_fs {
                let _ = ReleaseCapture();
                SendMessageW(hwnd, WM_NCLBUTTONDOWN, WPARAM(HTCAPTION as usize), lparam);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            show_context_menu(hwnd);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
            let shift_held = GetAsyncKeyState(VK_SHIFT.0 as i32) < 0;

            let (is_fs, aspect) = STATE.with(|s| {
                let borrow = s.borrow();
                let fs = borrow
                    .as_ref()
                    .map(|st| st.fullscreen_saved_rect.is_some())
                    .unwrap_or(false);
                let asp = borrow
                    .as_ref()
                    .and_then(|st| st.current_monitor().map(|m| m.aspect_ratio()))
                    .unwrap_or(16.0 / 9.0);
                (fs, asp)
            });

            if is_fs {
                return LRESULT(0);
            }

            if shift_held {
                let mut cur = RECT::default();
                if GetWindowRect(hwnd, &mut cur).is_ok() {
                    let cur_w = cur.right - cur.left;
                    let cur_h = cur.bottom - cur.top;
                    let step = ((cur_w as f64 * 0.12).round() as i32).max(24);
                    let new_w = if delta > 0 {
                        (cur_w + step).min(1400)
                    } else {
                        (cur_w - step).max(MIN_WIDTH)
                    };
                    let new_h = ((new_w as f64) / aspect).round().max(90.0) as i32;

                    let cx = (cur.left + cur.right) / 2;
                    let cy = (cur.top + cur.bottom) / 2;
                    let mon_rect = STATE.with(|s| {
                        let borrow = s.borrow();
                        borrow
                            .as_ref()
                            .and_then(|st| {
                                st.monitors
                                    .iter()
                                    .find(|m| {
                                        cx >= m.rect.left
                                            && cx < m.rect.right
                                            && cy >= m.rect.top
                                            && cy < m.rect.bottom
                                    })
                                    .or_else(|| st.monitors.iter().find(|m| m.is_primary))
                                    .or_else(|| st.monitors.first())
                                    .map(|m| m.rect)
                            })
                            .unwrap_or(RECT {
                                left: 0,
                                top: 0,
                                right: 1920,
                                bottom: 1080,
                            })
                    });

                    // Anchor to whichever horizontal/vertical edge the widget is closest to
                    // so it expands inward toward the center of the screen
                    let dist_left = (cx - mon_rect.left).abs();
                    let dist_right = (mon_rect.right - cx).abs();
                    let dist_top = (cy - mon_rect.top).abs();
                    let dist_bottom = (mon_rect.bottom - cy).abs();

                    let raw_x = if dist_right < dist_left {
                        cur.right - new_w
                    } else {
                        cur.left
                    };
                    let raw_y = if dist_bottom < dist_top {
                        cur.bottom - new_h
                    } else {
                        cur.top
                    };

                    let max_x = (mon_rect.right - new_w).max(mon_rect.left);
                    let max_y = (mon_rect.bottom - new_h).max(mon_rect.top);
                    let new_x = raw_x.clamp(mon_rect.left, max_x);
                    let new_y = raw_y.clamp(mon_rect.top, max_y);

                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        new_x,
                        new_y,
                        new_w,
                        new_h,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    capture_frame(hwnd);
                }
            } else {
                let mut new_opacity = None;
                STATE.with(|s| {
                    if let Some(state) = s.borrow_mut().as_mut() {
                        let step: i16 = if delta > 0 { 13 } else { -13 };
                        let next = (state.opacity as i16 + step).clamp(50, 255) as u8;
                        state.opacity = next;
                        new_opacity = Some(next);
                    }
                });
                if let Some(val) = new_opacity {
                    set_window_opacity(hwnd, val);
                }
            }
            LRESULT(0)
        }
        WM_SIZING => {
            let rect = &mut *(lparam.0 as *mut RECT);
            let aspect = STATE.with(|s| {
                s.borrow()
                    .as_ref()
                    .and_then(|st| st.current_monitor().map(|m| m.aspect_ratio()))
                    .unwrap_or(16.0 / 9.0)
            });

            let edge = wparam.0 as u32;
            match edge {
                WMSZ_TOP | WMSZ_BOTTOM => {
                    let h = (rect.bottom - rect.top).max((MIN_WIDTH as f64 / aspect).round() as i32);
                    let w = ((h as f64) * aspect).round() as i32;
                    if edge == WMSZ_TOP {
                        rect.top = rect.bottom - h;
                    } else {
                        rect.bottom = rect.top + h;
                    }
                    rect.right = rect.left + w;
                }
                WMSZ_LEFT | WMSZ_RIGHT | WMSZ_BOTTOMLEFT | WMSZ_BOTTOMRIGHT => {
                    let w = (rect.right - rect.left).max(MIN_WIDTH);
                    let h = ((w as f64) / aspect).round() as i32;
                    if edge == WMSZ_LEFT || edge == WMSZ_BOTTOMLEFT {
                        rect.left = rect.right - w;
                    } else {
                        rect.right = rect.left + w;
                    }
                    rect.bottom = rect.top + h;
                }
                WMSZ_TOPLEFT | WMSZ_TOPRIGHT => {
                    let w = (rect.right - rect.left).max(MIN_WIDTH);
                    let h = ((w as f64) / aspect).round() as i32;
                    if edge == WMSZ_TOPLEFT {
                        rect.left = rect.right - w;
                    } else {
                        rect.right = rect.left + w;
                    }
                    rect.top = rect.bottom - h;
                }
                _ => {}
            }
            LRESULT(1)
        }
        WM_TRAYICON => {
            let event = (lparam.0 & 0xFFFF) as u32;
            if event == WM_RBUTTONUP || event == WM_LBUTTONUP {
                show_context_menu(hwnd);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            handle_menu_command(hwnd, (wparam.0 & 0xFFFF) as u32);
            LRESULT(0)
        }
        WM_DESTROY => {
            remove_tray_icon(hwnd);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        let initial_state = AppState::new();
        let target_aspect = initial_state
            .current_monitor()
            .map(|m| m.aspect_ratio())
            .unwrap_or(16.0 / 9.0);

        let primary_rect = initial_state
            .monitors
            .iter()
            .find(|m| m.is_primary)
            .or_else(|| initial_state.monitors.first())
            .map(|m| m.rect)
            .unwrap_or(RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            });

        let init_w = 360;
        let init_h = ((init_w as f64) / target_aspect).round() as i32;
        let init_x = (primary_rect.right - init_w - 24).max(primary_rect.left);
        let init_y = (primary_rect.bottom - init_h - 64).max(primary_rect.top);
        let init_opacity = initial_state.opacity;

        STATE.with(|s| {
            *s.borrow_mut() = Some(initial_state);
        });

        let hinstance: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let class_name = w!("MonitorMiniWidgetClass");

        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance,
            hIcon: load_app_icon(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class_name,
            ..Default::default()
        };

        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT,
            class_name,
            w!("Monitor Mini Widget"),
            WS_POPUP | WS_VISIBLE,
            if init_x == 0 { CW_USEDEFAULT } else { init_x },
            if init_y == 0 { CW_USEDEFAULT } else { init_y },
            init_w,
            init_h,
            None,
            None,
            hinstance,
            None,
        )
        .expect("Failed to create widget window");

        set_window_opacity(hwnd, init_opacity);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
