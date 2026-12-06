use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicIsize, Ordering},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{
            Com::*,
            LibraryLoader::GetModuleHandleW,
            Threading::GetCurrentProcessId,
            Variant::{VARIANT, VT_I4},
        },
        UI::{
            Accessibility::*, HiDpi::*, Input::KeyboardAndMouse::*, Shell::*,
            WindowsAndMessaging::*,
        },
    },
    core::{HSTRING, Interface, w},
};

pub mod caption;
pub mod clipboard;
mod coodesker;
pub mod media;
pub mod pdf;
mod updates;
pub mod wheel;

static PDF_ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static READER_ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static IMAGE_ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static VIDEO_ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static MODAL_DIALOG_ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub struct ModalDialogGuard;
impl ModalDialogGuard {
    pub fn enter() -> Self {
        MODAL_DIALOG_ACTIVE.store(true, Ordering::Release);
        Self
    }
}
impl Drop for ModalDialogGuard {
    fn drop(&mut self) {
        MODAL_DIALOG_ACTIVE.store(false, Ordering::Release);
    }
}

pub fn reader_active(active: bool) {
    READER_ACTIVE.store(active, Ordering::Relaxed);
}
pub fn image_active(active: bool) {
    IMAGE_ACTIVE.store(active, Ordering::Relaxed);
}
pub fn video_active(active: bool) {
    VIDEO_ACTIVE.store(active, Ordering::Relaxed);
}
pub fn window_dpi_scale() -> f64 {
    unsafe {
        let dpi = current_window()
            .map(|hwnd| GetDpiForWindow(hwnd))
            .filter(|&d| d > 0)
            .unwrap_or_else(|| GetDpiForSystem());
        (dpi.max(96) as f64) / 96.0
    }
}
pub fn content_height() -> f64 {
    unsafe {
        if let Some(hwnd) = current_window() {
            let mut rect = RECT::default();
            if GetClientRect(hwnd, &mut rect).is_ok() {
                return (rect.bottom as f64 / (GetDpiForWindow(hwnd) as f64 / 96.0) - 32.0)
                    .max(1.0);
            }
        }
    }
    660.0
}
static PAGED_TEXT_ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn pdf_active(active: bool) {
    PDF_ACTIVE.store(active, Ordering::Relaxed);
}

pub fn paged_text_active(active: bool) {
    PAGED_TEXT_ACTIVE.store(active, Ordering::Relaxed);
}

pub fn content_width(inspector: bool) -> f64 {
    unsafe {
        if let Some(hwnd) = current_window() {
            let mut rect = RECT::default();
            if GetClientRect(hwnd, &mut rect).is_ok() {
                let dpi = GetDpiForWindow(hwnd) as f64 / 96.0;
                return (rect.right as f64 / dpi - if inspector { 265.0 } else { 0.0 }).max(1.0);
            }
        }
    }
    960.0
}

pub fn trace(message: &str) {
    if let Some(path) = std::env::var_os("QUICKPEEK_TRACE") {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis();
            let _ = writeln!(f, "{stamp} {} {message}", std::process::id());
        }
    }
}

static EDITABLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
static FOCUS_WINDOW: AtomicIsize = AtomicIsize::new(0);

fn window_has_class(hwnd: HWND, class_name: &str) -> bool {
    let mut name = [0u16; 128];
    unsafe {
        let len = GetClassNameW(hwnd, &mut name) as usize;
        name[..len].iter().copied().eq(class_name.encode_utf16())
    }
}

fn is_desktop_window(hwnd: HWND) -> bool {
    unsafe {
        let shell = GetShellWindow();
        if shell.is_invalid() {
            return false;
        }
        if hwnd == shell {
            return true;
        }
        if !window_has_class(hwnd, "WorkerW") {
            return false;
        }
        // Explorer can move the desktop icon view to a WorkerW window.
        let mut shell_pid = 0;
        let mut window_pid = 0;
        GetWindowThreadProcessId(shell, Some(&mut shell_pid));
        GetWindowThreadProcessId(hwnd, Some(&mut window_pid));
        shell_pid != 0
            && shell_pid == window_pid
            && FindWindowExW(Some(hwnd), None, w!("SHELLDLL_DefView"), None).is_ok()
    }
}

fn desktop_icon_focus(hwnd: HWND) -> Option<HWND> {
    unsafe {
        let thread = GetWindowThreadProcessId(hwnd, None);
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if thread == 0
            || GetGUIThreadInfo(thread, &mut info).is_err()
            || (info.flags & (GUI_INMENUMODE | GUI_POPUPMENUMODE | GUI_SYSTEMMENUMODE)).0 != 0
        {
            return None;
        }
        let focus = info.hwndFocus;
        // A rename editor has its own focus window, so leave Space to the editor.
        if (window_has_class(focus, "SysListView32")
            && GetParent(focus).is_ok_and(|view| window_has_class(view, "SHELLDLL_DefView")))
            || coodesker::desktop_view(hwnd) == Some(focus)
        {
            return Some(focus);
        }
        None
    }
}

pub struct FocusMonitor(std::sync::Arc<std::sync::atomic::AtomicBool>);
impl FocusMonitor {
    pub fn start(explorer: bool) -> Self {
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancelled = stop.clone();
        std::thread::spawn(move || unsafe {
            if CoInitializeEx(None, COINIT_MULTITHREADED).ok().is_err() {
                return;
            }
            let automation: Option<IUIAutomation> =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok();
            while !cancelled.load(Ordering::Relaxed) {
                let hwnd = GetForegroundWindow();
                if if explorer {
                    !window_has_class(hwnd, "CabinetWClass")
                } else {
                    let mut owner = 0;
                    GetWindowThreadProcessId(hwnd, Some(&mut owner));
                    owner != GetCurrentProcessId()
                } {
                    FOCUS_WINDOW.store(0, Ordering::Release);
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    continue;
                }
                let editable = focused_editable(automation.as_ref(), explorer);
                if GetForegroundWindow() == hwnd {
                    EDITABLE.store(editable, Ordering::Release);
                    FOCUS_WINDOW.store(hwnd.0 as isize, Ordering::Release);
                }
                std::thread::sleep(std::time::Duration::from_millis(40));
            }
            drop(automation);
            CoUninitialize();
        });
        Self(stop)
    }
}
fn focused_editable(automation: Option<&IUIAutomation>, fail_closed: bool) -> bool {
    unsafe {
        automation
            .and_then(|a| a.GetFocusedElement().ok())
            .and_then(|e| {
                let t = e.CurrentControlType().ok()?;
                let class = e.CurrentClassName().ok()?.to_string().to_ascii_lowercase();
                Some(
                    t == UIA_EditControlTypeId
                        || t == UIA_ComboBoxControlTypeId
                        || class.contains("rename")
                        || class.contains("edit"),
                )
            })
            .unwrap_or(fail_closed)
    }
}
impl Drop for FocusMonitor {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}
fn is_editing(hwnd: HWND) -> bool {
    unsafe {
        let thread = GetWindowThreadProcessId(hwnd, None);
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if GetGUIThreadInfo(thread, &mut info).is_ok() {
            let mut name = [0u16; 128];
            let len = GetClassNameW(info.hwndFocus, &mut name);
            let class = String::from_utf16_lossy(&name[..len as usize]).to_ascii_lowercase();
            if class.contains("edit") {
                return true;
            }
        }
        FOCUS_WINDOW.load(Ordering::Acquire) != hwnd.0 as isize || EDITABLE.load(Ordering::Acquire)
    }
}

// MAKEINTRESOURCEW(1), a resource identifier rather than a dereferenced pointer.
#[allow(clippy::manual_dangling_ptr)]
fn app_icon() -> Option<HICON> {
    unsafe {
        let instance = GetModuleHandleW(None).ok()?;
        LoadIconW(
            Some(instance.into()),
            windows::core::PCWSTR(1usize as *const u16),
        )
        .ok()
    }
}
static PREVIEW_WORK_AREA: std::sync::Mutex<Option<RECT>> = std::sync::Mutex::new(None);

pub fn prepare_preview() {
    unsafe {
        // WinUI enables DPI awareness later; capture physical coordinates now.
        let previous = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let monitor = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            trace(&format!("work area {:?}", info.rcWork));
            *PREVIEW_WORK_AREA.lock().unwrap() = Some(info.rcWork);
        }
        SetThreadDpiAwarenessContext(previous);
    }
}
fn fit_preview(area: RECT, width: i32, height: i32) -> (i32, i32, i32, i32) {
    let w = width.min(area.right - area.left);
    let h = height.min(area.bottom - area.top);
    (
        area.left + (area.right - area.left - w) / 2,
        area.top + (area.bottom - area.top - h) / 2,
        w,
        h,
    )
}
fn cascade_preview(
    area: RECT,
    width: i32,
    height: i32,
    step: i32,
    existing: &[RECT],
) -> (i32, i32, i32, i32) {
    let (base_x, base_y, w, h) = fit_preview(area, width, height);
    let step = step.max(1);
    let collides = |x: i32, y: i32| {
        existing
            .iter()
            .any(|r| (r.left - x).abs() < step / 2 && (r.top - y).abs() < step / 2)
    };
    if !collides(base_x, base_y) {
        return (base_x, base_y, w, h);
    }
    let max_x = (area.right - w).max(area.left);
    let max_y = (area.bottom - h).max(area.top);
    let mut x = base_x;
    let mut y = base_y;
    for i in 1..=16 {
        x += step;
        y += step;
        if x > max_x || y > max_y {
            let wrap = (i % 4) * step;
            x = (area.left + wrap).min(max_x);
            y = (area.top + wrap).min(max_y);
        }
        if !collides(x, y) {
            return (x, y, w, h);
        }
    }
    (x.clamp(area.left, max_x), y.clamp(area.top, max_y), w, h)
}
unsafe fn is_preview_window(hwnd: HWND) -> bool {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool()
            || !GetWindow(hwnd, GW_OWNER).unwrap_or_default().0.is_null()
        {
            return false;
        }
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (ex & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0)) != 0 {
            return false;
        }
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        (style & WS_THICKFRAME.0) != 0
    }
}
fn existing_preview_rects(exclude: HWND) -> Vec<RECT> {
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    let Ok(exe) = std::env::current_exe() else {
        return Vec::new();
    };
    let Some(expected) = exe.file_name().map(|s| s.to_os_string()) else {
        return Vec::new();
    };
    struct State {
        exclude: HWND,
        expected: std::ffi::OsString,
        rects: Vec<RECT>,
    }
    unsafe extern "system" fn collect(hwnd: HWND, param: LPARAM) -> windows::core::BOOL {
        unsafe {
            let state = &mut *(param.0 as *mut State);
            if hwnd == state.exclude
                || !is_preview_window(hwnd)
                || IsIconic(hwnd).as_bool()
                || IsZoomed(hwnd).as_bool()
            {
                return true.into();
            }
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == 0 {
                return true.into();
            }
            let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                return true.into();
            };
            let mut buf = [0u16; 512];
            let mut len = buf.len() as u32;
            let matched = QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                windows::core::PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
            .is_ok()
                && Path::new(&std::ffi::OsString::from(String::from_utf16_lossy(
                    &buf[..len as usize],
                )))
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case(&state.expected));
            let _ = CloseHandle(process);
            if matched {
                let mut rect = RECT::default();
                if GetWindowRect(hwnd, &mut rect).is_ok() {
                    state.rects.push(rect);
                }
            }
            true.into()
        }
    }
    let mut state = State {
        exclude,
        expected,
        rects: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM((&mut state as *mut State) as isize));
    }
    state.rects
}
#[cfg(feature = "gpui-preview")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuiMenuAction {
    CopyImage,
    RotateLeft,
    RotateRight,
    ActualPixels,
    FitWindow,
    Classic,
}

#[cfg(feature = "gpui-preview")]
pub fn gpui_menu(is_image: bool) -> Option<GpuiMenuAction> {
    unsafe {
        let hwnd = current_window()?;
        let menu = CreatePopupMenu().ok()?;
        let mut point = POINT::default();
        let _ = GetCursorPos(&mut point);
        if is_image {
            let _ = AppendMenuW(menu, MF_STRING, 10, w!("复制图片\tCtrl+C"));
            let _ = AppendMenuW(menu, MF_STRING, 11, w!("向左旋转 90°\tL"));
            let _ = AppendMenuW(menu, MF_STRING, 12, w!("向右旋转 90°\tR"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(menu, MF_STRING, 13, w!("实际大小 (100%)\t1"));
            let _ = AppendMenuW(menu, MF_STRING, 14, w!("适应窗口\t0"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        }
        let _ = AppendMenuW(menu, MF_STRING, 1, w!("完整预览\tEnter"));
        let choice = TrackPopupMenu(menu, TPM_RETURNCMD, point.x, point.y, Some(0), hwnd, None);
        let _ = DestroyMenu(menu);
        match choice.0 {
            1 => Some(GpuiMenuAction::Classic),
            10 => Some(GpuiMenuAction::CopyImage),
            11 => Some(GpuiMenuAction::RotateLeft),
            12 => Some(GpuiMenuAction::RotateRight),
            13 => Some(GpuiMenuAction::ActualPixels),
            14 => Some(GpuiMenuAction::FitWindow),
            _ => None,
        }
    }
}
pub fn activate_preview() {
    activate_window(false);
}
#[cfg(feature = "gpui-preview")]
pub fn present_reader() {
    activate_window(true);
}
fn activate_window(skip_animation: bool) {
    unsafe {
        let previous = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        if let Some(hwnd) = current_window() {
            use windows::Win32::Graphics::Dwm::{
                DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_TRANSITIONS_FORCEDISABLED,
                DwmSetWindowAttribute,
            };
            if skip_animation {
                let disable = windows::core::BOOL(1);
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_TRANSITIONS_FORCEDISABLED,
                    (&raw const disable).cast(),
                    size_of_val(&disable) as u32,
                );
            }
            let border = DWMWA_COLOR_NONE;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                (&raw const border).cast(),
                size_of_val(&border) as u32,
            );
            let mut rect = RECT::default();
            let area = *PREVIEW_WORK_AREA.lock().unwrap();
            let existing = existing_preview_rects(hwnd);
            let step = ((40 * GetDpiForWindow(hwnd).max(96) as i32) / 96).max(24);
            if let Some(area) = area
                && GetWindowRect(hwnd, &mut rect).is_ok()
            {
                trace(&format!("initial bounds {rect:?}"));
                let (x, y, width, height) = cascade_preview(
                    area,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    step,
                    &existing,
                );
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_NOTOPMOST),
                    x,
                    y,
                    width,
                    height,
                    SWP_FRAMECHANGED | SWP_SHOWWINDOW,
                );
            } else {
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_NOTOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
                );
            }
            let foreground_thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
            let thread = windows::Win32::System::Threading::GetCurrentThreadId();
            let attached = foreground_thread != 0
                && foreground_thread != thread
                && windows::Win32::System::Threading::AttachThreadInput(
                    thread,
                    foreground_thread,
                    true,
                )
                .as_bool();
            let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
            let _ = SetForegroundWindow(hwnd);
            // Moving between monitors can synchronously resize WinUI via
            // WM_DPICHANGED. Position using the resulting physical size.
            if let Some(area) = area
                && GetWindowRect(hwnd, &mut rect).is_ok()
            {
                let step = ((40 * GetDpiForWindow(hwnd).max(96) as i32) / 96).max(24);
                let (x, y, w, h) = cascade_preview(
                    area,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    step,
                    &existing,
                );
                let _ = SetWindowPos(hwnd, Some(HWND_TOP), x, y, w, h, SWP_SHOWWINDOW);
            }
            let mut final_rect = RECT::default();
            let _ = GetWindowRect(hwnd, &mut final_rect);
            trace(&format!("activated bounds {final_rect:?}"));
            if attached {
                let _ = windows::Win32::System::Threading::AttachThreadInput(
                    thread,
                    foreground_thread,
                    false,
                );
            }
        }
        SetThreadDpiAwarenessContext(previous);
    }
}
pub fn pin_preview(pinned: bool) {
    unsafe {
        if let Some(hwnd) = current_window() {
            let _ = SetWindowPos(
                hwnd,
                Some(if pinned { HWND_TOPMOST } else { HWND_NOTOPMOST }),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}
pub fn set_window_icon() {
    unsafe {
        if let (Some(hwnd), Some(icon)) = (current_window(), app_icon()) {
            for size in [0, 1] {
                SendMessageW(
                    hwnd,
                    WM_SETICON,
                    Some(WPARAM(size)),
                    Some(LPARAM(icon.0 as isize)),
                );
            }
        }
    }
}
pub fn toggle_maximize() {
    unsafe {
        if let Some(hwnd) = current_window() {
            let _ = ShowWindow(
                hwnd,
                if IsZoomed(hwnd).as_bool() {
                    SW_RESTORE
                } else {
                    SW_MAXIMIZE
                },
            );
        }
    }
}
type KeyCallback = Option<Box<dyn Fn(u32)>>;
thread_local! { static KEY_CALLBACK: std::cell::RefCell<KeyCallback> = const { std::cell::RefCell::new(None) }; }
thread_local! { static KEY_DOWN: std::cell::RefCell<[bool;256]> = const { std::cell::RefCell::new([false;256]) }; }
pub struct KeyboardGuard(HHOOK);
impl Drop for KeyboardGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = UnhookWindowsHookEx(self.0);
        }
        KEY_CALLBACK.with(|c| {
            c.borrow_mut().take();
        });
    }
}
pub fn install_keys(callback: impl Fn(u32) + 'static) -> Result<KeyboardGuard, String> {
    KEY_DOWN.with(|down| unsafe {
        down.borrow_mut()[32] = GetAsyncKeyState(VK_SPACE.0 as i32) < 0;
    });
    unsafe extern "system" fn hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe {
            if code == HC_ACTION as i32 && w.0 == WM_KEYUP as usize {
                let key = (*(l.0 as *const KBDLLHOOKSTRUCT)).vkCode as usize;
                if key < 256 {
                    KEY_DOWN.with(|down| down.borrow_mut()[key] = false);
                }
            }
            if code == HC_ACTION as i32 && w.0 == WM_KEYDOWN as usize {
                let event = &*(l.0 as *const KBDLLHOOKSTRUCT);
                if READER_ACTIVE.load(Ordering::Relaxed)
                    && matches!(event.vkCode, 187 | 189 | 107 | 109)
                {
                    return CallNextHookEx(None, code, w, l);
                }
                if matches!(event.vkCode, 33 | 34) && !PAGED_TEXT_ACTIVE.load(Ordering::Relaxed) {
                    return CallNextHookEx(None, code, w, l);
                }
                if PDF_ACTIVE.load(Ordering::Relaxed)
                    && (matches!(
                        event.vkCode,
                        13 | 32 | 33 | 34 | 37 | 39 | 187 | 189 | 107 | 109
                    ) || (matches!(event.vkCode, 70 | 82)
                        && GetAsyncKeyState(VK_CONTROL.0 as i32) < 0))
                {
                    return CallNextHookEx(None, code, w, l);
                }
                if MODAL_DIALOG_ACTIVE.load(Ordering::Acquire) {
                    return CallNextHookEx(None, code, w, l);
                }
                let foreground = GetForegroundWindow();
                let mut pid = 0;
                GetWindowThreadProcessId(foreground, Some(&mut pid));
                if pid != GetCurrentProcessId() || !is_preview_window(foreground) {
                    return CallNextHookEx(None, code, w, l);
                }
                let ctrl = GetAsyncKeyState(VK_CONTROL.0 as i32) < 0;
                let alt = GetAsyncKeyState(VK_MENU.0 as i32) < 0;
                let shift = GetAsyncKeyState(VK_SHIFT.0 as i32) < 0;
                let image = IMAGE_ACTIVE.load(Ordering::Relaxed);
                let video = VIDEO_ACTIVE.load(Ordering::Relaxed);
                let shortcut = ctrl
                    && !alt
                    && !shift
                    && ([70, 73, 82, 79, 76].contains(&event.vkCode)
                        || (image && [67, 48, 49, 96, 97].contains(&event.vkCode))
                        || (video && [67, 83].contains(&event.vkCode)));
                let plain = !ctrl && !alt && !shift;
                let image_plain = image && plain && [76, 82, 48, 49, 96, 97].contains(&event.vkCode);
                let video_plain = video && plain && [188, 190].contains(&event.vkCode);
                let common_key =
                    [27, 32, 33, 34, 37, 39, 13, 187, 189, 107, 109].contains(&event.vkCode);
                if shortcut || image_plain || video_plain || common_key {
                    let editing = is_editing(foreground);
                    trace(&format!("key {} editing={editing}", event.vkCode));
                    if shortcut || event.vkCode == 27 || !editing {
                        let repeat = KEY_DOWN.with(|down| {
                            let mut down = down.borrow_mut();
                            let old = down[event.vkCode as usize];
                            down[event.vkCode as usize] = true;
                            old
                        });
                        if !repeat {
                            KEY_CALLBACK.with(|c| {
                                if let Some(f) = c.borrow().as_ref() {
                                    f(event.vkCode | if shortcut { 0x10000 } else { 0 });
                                }
                            });
                        }
                        return LRESULT(1);
                    }
                }
            }
            CallNextHookEx(None, code, w, l)
        }
    }
    KEY_CALLBACK.with(|c| *c.borrow_mut() = Some(Box::new(callback)));
    unsafe {
        SetWindowsHookExW(
            WH_KEYBOARD_LL,
            Some(hook),
            Some(GetModuleHandleW(None).map_err(|e| e.to_string())?.into()),
            0,
        )
        .map(KeyboardGuard)
        .map_err(|e| e.to_string())
    }
}

static BROKER: AtomicIsize = AtomicIsize::new(0);
static SPACE_DOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
const OPEN_SELECTION: u32 = WM_APP + 1;
const TRAY: u32 = WM_APP + 2;
thread_local! { static REQUESTS: std::cell::RefCell<Option<std::sync::mpsc::Sender<isize>>> = const { std::cell::RefCell::new(None) }; }

pub fn show_error(error: &str) {
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(error),
            w!("QuickPeek"),
            MB_OK | MB_ICONERROR,
        );
    }
}

pub fn open_external(path: &Path) {
    unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(path.as_os_str()),
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
}
pub fn reveal(path: &Path) {
    let _ = Command::new("explorer.exe")
        .arg(format!("/select,{}", path.display()))
        .spawn();
}

pub fn pick_file() -> Option<PathBuf> {
    let _modal = ModalDialogGuard::enter();
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        dialog
            .SetOptions(FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM)
            .ok()?;
        let owner = current_window();
        dialog.Show(owner).ok()?;
        let value = dialog
            .GetResult()
            .ok()?
            .GetDisplayName(SIGDN_FILESYSPATH)
            .ok()?;
        let result = value.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(value.0.cast()));
        if let Some(hwnd) = owner {
            let _ = SetForegroundWindow(hwnd);
        }
        result
    }
}

pub fn current_window() -> Option<HWND> {
    window_for_process(unsafe { GetCurrentProcessId() })
}
fn window_for_process(owner: u32) -> Option<HWND> {
    unsafe extern "system" fn collect(hwnd: HWND, param: LPARAM) -> windows::core::BOOL {
        unsafe {
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            let (owner, result) = &mut *(param.0 as *mut (u32, HWND));
            if pid == *owner && is_preview_window(hwnd) {
                *result = hwnd;
                return false.into();
            }
            true.into()
        }
    }
    let mut data = (owner, HWND::default());
    unsafe {
        let _ = EnumWindows(
            Some(collect),
            LPARAM((&mut data as *mut (u32, HWND)) as isize),
        );
    }
    (!data.1.0.is_null()).then_some(data.1)
}

pub fn read_nav_from_stdin() -> Option<Vec<PathBuf>> {
    use windows::Win32::{
        Storage::FileSystem::{FILE_TYPE_DISK, FILE_TYPE_PIPE, GetFileType},
        System::Console::{GetStdHandle, STD_INPUT_HANDLE},
    };
    let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE).ok()? };
    if handle.is_invalid() || handle.0.is_null() {
        return None;
    }
    let kind = unsafe { GetFileType(handle) };
    if kind != FILE_TYPE_PIPE && kind != FILE_TYPE_DISK {
        return None;
    }
    let mut stdin = std::io::stdin().lock();
    crate::core::decode_nav_frame(&mut stdin)
}

pub fn spawn_preview(
    classic: bool,
    path: &Path,
    nav_list: Option<&[PathBuf]>,
    wait_for_pipe: bool,
) -> Result<std::process::Child, String> {
    use std::io::Write;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut cmd = Command::new(exe);
    let frame = nav_list
        .filter(|f| !f.is_empty())
        .and_then(|files| crate::core::encode_nav_frame(files).ok());
    if frame.is_some() {
        cmd.arg("--nav-stdin").stdin(std::process::Stdio::piped());
    }
    cmd.arg(if classic { "--classic" } else { "--preview" })
        .arg(path);
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    unsafe {
        let _ = AllowSetForegroundWindow(child.id());
    }
    if let (Some(frame), Some(mut pipe)) = (frame, child.stdin.take()) {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = pipe.write_all(&frame);
            let _ = pipe.flush();
            drop(pipe);
            let _ = tx.send(());
        });
        if wait_for_pipe {
            let _ = rx.recv_timeout(std::time::Duration::from_millis(1500));
        }
    }
    Ok(child)
}

unsafe fn shell_item_path(item: &IShellItem) -> Option<PathBuf> {
    unsafe {
        let value = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = value.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(value.0.cast()));
        path
    }
}

unsafe fn shell_item_is_file_candidate(item: &IShellItem) -> bool {
    use windows::Win32::System::SystemServices::{SFGAO_FILESYSTEM, SFGAO_FOLDER, SFGAO_STREAM};
    unsafe {
        let mask = SFGAO_FILESYSTEM | SFGAO_FOLDER | SFGAO_STREAM;
        let Ok(attrs) = item.GetAttributes(mask) else {
            return false;
        };
        if (attrs & SFGAO_FILESYSTEM).0 == 0 {
            return false;
        }
        // Zip/cab archives carry both SFGAO_FOLDER and SFGAO_STREAM; keep them, skip real folders.
        (attrs & SFGAO_FOLDER).0 == 0 || (attrs & SFGAO_STREAM).0 != 0
    }
}

unsafe fn folder_view_order(folder: &IFolderView2, selected: &Path) -> Option<Vec<PathBuf>> {
    const MAX_VIEW_ITEMS: usize = 5000;
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
    let mut raw = Vec::new();
    let flags = _SVGIO(SVGIO_ALLVIEW.0 | SVGIO_FLAG_VIEWORDER.0);
    if let Ok(items) = unsafe { folder.Items::<IShellItemArray>(flags) } {
        let count = unsafe { items.GetCount().ok()? } as usize;
        if count == 0 || count > MAX_VIEW_ITEMS {
            return None;
        }
        raw.reserve(count);
        for i in 0..count {
            if (i & 63) == 63 && std::time::Instant::now() >= deadline {
                return None;
            }
            let Ok(item) = (unsafe { items.GetItemAt(i as u32) }) else {
                continue;
            };
            if !unsafe { shell_item_is_file_candidate(&item) } {
                continue;
            }
            if let Some(path) = unsafe { shell_item_path(&item) } {
                raw.push(path);
            }
        }
        return crate::core::filter_explorer_order(selected, &raw);
    }
    let count = unsafe { folder.ItemCount(SVGIO_ALLVIEW).ok()? };
    if count <= 0 || count as usize > MAX_VIEW_ITEMS {
        return None;
    }
    raw.reserve(count as usize);
    for i in 0..count {
        if (i & 63) == 63 && std::time::Instant::now() >= deadline {
            return None;
        }
        let Ok(item) = (unsafe { folder.GetItem::<IShellItem>(i) }) else {
            continue;
        };
        if !unsafe { shell_item_is_file_candidate(&item) } {
            continue;
        }
        if let Some(path) = unsafe { shell_item_path(&item) } {
            raw.push(path);
        }
    }
    crate::core::filter_explorer_order(selected, &raw)
}

fn shell_view_context(view: &IShellView) -> Option<crate::core::LaunchContext> {
    unsafe {
        let folder = view.cast::<IFolderView2>().ok()?;
        let selection = folder.GetSelection(false).ok()?;
        if selection.GetCount().ok()? == 0 {
            return None;
        }
        let selected_item = selection.GetItemAt(0).ok()?;
        let path = shell_item_path(&selected_item)?;
        let nav_list = if shell_item_is_file_candidate(&selected_item) {
            folder_view_order(&folder, &path)
        } else {
            None
        };
        Some(crate::core::LaunchContext { path, nav_list })
    }
}

fn native_desktop_context(shell: &IShellWindows) -> Option<crate::core::LaunchContext> {
    unsafe {
        let mut desktop = VARIANT::default();
        let location = &mut *desktop.Anonymous.Anonymous;
        location.vt = VT_I4;
        location.Anonymous.lVal = CSIDL_DESKTOP as i32;
        let mut desktop_hwnd = 0;
        let dispatch = shell
            .FindWindowSW(
                &desktop,
                &VARIANT::default(),
                SWC_DESKTOP,
                &mut desktop_hwnd,
                SWFO_NEEDDISPATCH,
            )
            .ok()?;
        let browser = dispatch
            .cast::<IServiceProvider>()
            .ok()?
            .QueryService::<IShellBrowser>(&SID_STopLevelBrowser)
            .ok()?;
        shell_view_context(&browser.QueryActiveShellView().ok()?)
    }
}

fn shell_selection_context(foreground: HWND) -> Option<crate::core::LaunchContext> {
    unsafe {
        let shell: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL).ok()?;
        if is_desktop_window(foreground) {
            // Coodesker can keep keyboard focus on Explorer's desktop list while
            // managing its own file selection. Check both selection sources.
            return native_desktop_context(&shell).or_else(|| {
                let path = coodesker::selected_path(coodesker::desktop_view(foreground)?)?;
                Some(crate::core::LaunchContext {
                    path,
                    nav_list: None,
                })
            });
        }
        let mut has_tabs = false;
        let mut active_tab = None;
        let mut candidate =
            FindWindowExW(Some(foreground), None, w!("ShellTabWindowClass"), None).ok();
        while let Some(hwnd) = candidate {
            has_tabs = true;
            if IsWindowVisible(hwnd).as_bool() {
                active_tab = Some(hwnd);
                break;
            }
            candidate =
                FindWindowExW(Some(foreground), Some(hwnd), w!("ShellTabWindowClass"), None).ok();
        }

        for i in 0..shell.Count().ok()? {
            let Ok(dispatch) = shell.Item(&i.into()) else {
                continue;
            };
            let Ok(browser) = dispatch.cast::<IWebBrowserApp>() else {
                continue;
            };
            if browser.HWND().ok()?.0 != foreground.0 as isize {
                continue;
            }
            // Windows 11 tabs share the top-level HWND. The shell browser owns
            // a tab-specific child; hidden tabs must never provide selection or view order.
            if let Ok(service) = dispatch.cast::<IServiceProvider>()
                && let Ok(tab) = service.QueryService::<IShellBrowser>(&SID_STopLevelBrowser)
                && let Ok(tab_hwnd) = tab.GetWindow()
            {
                if !IsWindowVisible(tab_hwnd).as_bool() {
                    continue;
                }
                if has_tabs && active_tab != Some(tab_hwnd) {
                    continue;
                }
                return shell_view_context(&tab.QueryActiveShellView().ok()?);
            }
            if has_tabs {
                continue;
            }
            let document = browser.Document().ok()?;
            let folder = document.cast::<IShellFolderViewDual>().ok()?;
            let selected_items = folder.SelectedItems().ok()?;
            if selected_items.Count().ok()? == 0 {
                return None;
            }
            let item = selected_items.Item(&0i32.into()).ok()?;
            let selected = PathBuf::from(item.Path().ok()?.to_string());
            let selected_is_folder = item.IsFolder().is_ok_and(|v| v.as_bool());
            let nav_list = if selected_is_folder {
                None
            } else {
                folder.Folder().ok().and_then(|f| {
                    let items = f.Items().ok()?;
                    let count = items.Count().ok()?;
                    if count <= 0 || count > 5000 {
                        return None;
                    }
                    let mut raw = Vec::with_capacity(count as usize);
                    for idx in 0..count {
                        if let Ok(entry) = items.Item(&idx.into())
                            && !entry.IsFolder().is_ok_and(|v| v.as_bool())
                            && let Ok(path) = entry.Path()
                        {
                            raw.push(PathBuf::from(path.to_string()));
                        }
                    }
                    crate::core::filter_explorer_order(&selected, &raw)
                })
            };
            return Some(crate::core::LaunchContext {
                path: selected,
                nav_list,
            });
        }
        None
    }
}

unsafe extern "system" fn keyboard(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if code == HC_ACTION as i32
            && wparam.0 == WM_KEYUP as usize
            && (*(lparam.0 as *const KBDLLHOOKSTRUCT)).vkCode == VK_SPACE.0 as u32
        {
            SPACE_DOWN.store(false, Ordering::Relaxed);
        }
        if code == HC_ACTION as i32 && wparam.0 == WM_KEYDOWN as usize {
            let event = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
            if event.vkCode == VK_SPACE.0 as u32
                && GetAsyncKeyState(VK_CONTROL.0 as i32) >= 0
                && GetAsyncKeyState(VK_MENU.0 as i32) >= 0
                && GetAsyncKeyState(VK_SHIFT.0 as i32) >= 0
            {
                let hwnd = GetForegroundWindow();
                let explorer = window_has_class(hwnd, "CabinetWClass");
                if explorer || (is_desktop_window(hwnd) && desktop_icon_focus(hwnd).is_some()) {
                    // Leave Space untouched in search/address/rename fields, including Win11 XAML fields.
                    let editing_or_unknown = explorer && is_editing(hwnd);
                    let was_down = SPACE_DOWN.swap(true, Ordering::Relaxed);
                    if !was_down || GetAsyncKeyState(VK_SPACE.0 as i32) >= 0 {
                        let _ = PostMessageW(
                            Some(HWND(BROKER.load(Ordering::Relaxed) as *mut _)),
                            OPEN_SELECTION,
                            WPARAM(hwnd.0 as usize),
                            LPARAM(0),
                        );
                    }
                    // Leave input intact while the UIA sample is pending. The worker
                    // resolves the actual focused control before opening anything.
                    if !editing_or_unknown {
                        return LRESULT(1);
                    }
                }
            }
        }
        CallNextHookEx(None, code, wparam, lparam)
    }
}

static ABOUT_OPEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn show_about() {
    if ABOUT_OPEN.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(|| {
        let version = env!("CARGO_PKG_VERSION");
        let build_date = env!("QUICKPEEK_BUILD_DATE");
        let git_hash = env!("QUICKPEEK_GIT_HASH");
        let mut text = format!("QuickPeek v{version}\n构建日期：{build_date}");
        if !git_hash.is_empty() {
            text.push_str(&format!("\n提交版本：{git_hash}"));
        }
        text.push_str(&format!(
            "\n运行架构：Windows {}\n\n选中文件后按空格键即可快速预览。\nhttps://github.com/Nex-Z/QuickPeek",
            std::env::consts::ARCH
        ));
        unsafe {
            MessageBoxW(
                None,
                &HSTRING::from(text),
                w!("关于 QuickPeek"),
                MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND | MB_TOPMOST,
            );
        }
        ABOUT_OPEN.store(false, Ordering::Release);
    });
}

unsafe extern "system" fn broker_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            OPEN_SELECTION => {
                REQUESTS.with(|q| {
                    if let Some(tx) = q.borrow().as_ref() {
                        let _ = tx.send(w.0 as isize);
                    }
                });
                LRESULT(0)
            }
            TRAY if l.0 as u32 == WM_LBUTTONDBLCLK => {
                if let Ok(exe) = std::env::current_exe() {
                    let _ = Command::new(exe).arg("--preview").spawn();
                }
                LRESULT(0)
            }
            TRAY if l.0 as u32 == WM_RBUTTONUP => {
                if let Ok(menu) = CreatePopupMenu() {
                    let _ = AppendMenuW(menu, MF_STRING, 1, w!("打开预览…"));
                    let checked = |on| {
                        if on {
                            MF_STRING | MF_CHECKED
                        } else {
                            MF_STRING
                        }
                    };
                    let _ = AppendMenuW(menu, MF_STRING, 3, w!("检查更新…"));
                    let _ = AppendMenuW(menu, checked(updates::automatic()), 4, w!("自动更新"));
                    let _ = AppendMenuW(menu, checked(updates::startup()), 5, w!("开机自启"));
                    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
                    let _ = AppendMenuW(menu, MF_STRING, 6, w!("关于 QuickPeek…"));
                    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
                    let _ = AppendMenuW(menu, MF_STRING, 2, w!("退出 QuickPeek"));
                    let mut point = POINT::default();
                    let _ = GetCursorPos(&mut point);
                    let _ = SetForegroundWindow(hwnd);
                    let choice =
                        TrackPopupMenu(menu, TPM_RETURNCMD, point.x, point.y, Some(0), hwnd, None)
                            .0;
                    let _ = DestroyMenu(menu);
                    if choice == 3 {
                        updates::check(true);
                    } else if choice == 4 {
                        if let Err(e) = updates::toggle_auto() {
                            show_error(&e);
                        } else if updates::automatic() {
                            updates::check(false);
                        }
                    } else if choice == 5 {
                        if let Err(e) = updates::toggle_startup() {
                            show_error(&e);
                        }
                    } else if choice == 6 {
                        show_about();
                    } else if choice == 2 {
                        let _ = DestroyWindow(hwnd);
                    } else if choice == 1
                        && let Ok(exe) = std::env::current_exe()
                    {
                        let _ = Command::new(exe).arg("--preview").spawn();
                    }
                }
                LRESULT(0)
            }
            WM_TIMER if w.0 == 17 => {
                SetTimer(Some(hwnd), 17, 24 * 60 * 60 * 1000, None);
                if updates::automatic() {
                    updates::check(false);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                trace("broker WM_DESTROY");
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, w, l),
        }
    }
}

#[cfg(feature = "gpui-preview")]
fn standby_worker() -> Option<std::process::Child> {
    Command::new(std::env::current_exe().ok()?)
        .arg("--standby")
        .stdin(std::process::Stdio::piped())
        .spawn()
        .ok()
}

fn shell_selection_has_focus(hwnd: HWND, automation: Option<&IUIAutomation>) -> bool {
    if unsafe { GetForegroundWindow() } != hwnd {
        return false;
    }
    if is_desktop_window(hwnd) {
        desktop_icon_focus(hwnd).is_some()
    } else {
        !focused_editable(automation, true)
    }
}

fn selection_worker(requests: std::sync::mpsc::Receiver<isize>) {
    unsafe {
        if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_err() {
            return;
        }
        {
            let automation: Option<IUIAutomation> =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok();
            #[cfg(feature = "gpui-preview")]
            let mut standby = standby_worker();
            #[cfg(feature = "gpui-preview")]
            let mut used = false;
            #[allow(clippy::while_let_loop)]
            loop {
                #[cfg(feature = "gpui-preview")]
                let target = if used {
                    match requests.recv_timeout(std::time::Duration::from_secs(30)) {
                        Ok(hwnd) => hwnd,
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                            if standby
                                .as_ref()
                                .is_some_and(|p| window_for_process(p.id()).is_none())
                            {
                                drop(standby.take());
                                standby = standby_worker();
                                used = false;
                            }
                            continue;
                        }
                    }
                } else if let Ok(hwnd) = requests.recv() {
                    hwnd
                } else {
                    break;
                };
                #[cfg(not(feature = "gpui-preview"))]
                let Ok(target) = requests.recv() else { break };
                trace("preview request");
                let hwnd = HWND(target as *mut _);
                if !shell_selection_has_focus(hwnd, automation.as_ref()) {
                    continue;
                }
                let mut context = shell_selection_context(hwnd);
                if context.is_none() {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                    if shell_selection_has_focus(hwnd, automation.as_ref()) {
                        context = shell_selection_context(hwnd);
                    }
                }
                let Some(context) = context else {
                    continue;
                };
                if GetForegroundWindow() != hwnd {
                    continue;
                }
                #[cfg(feature = "gpui-preview")]
                if crate::gpui_preview::supports(&context.path) {
                    trace("selection ready");
                    use std::io::Write;
                    if standby
                        .as_mut()
                        .is_none_or(|child| !matches!(child.try_wait(), Ok(None)))
                    {
                        standby = standby_worker();
                    }
                    let standby_idle = standby
                        .as_ref()
                        .is_some_and(|child| window_for_process(child.id()).is_none());
                    if standby_idle && let Ok(payload) = serde_json::to_vec(&context) {
                        let sent = standby.as_mut().is_some_and(|child| {
                            let _ = AllowSetForegroundWindow(child.id());
                            let Some(pipe) = child.stdin.as_mut() else {
                                return false;
                            };
                            let mut frame = Vec::with_capacity(4 + payload.len());
                            frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
                            frame.extend_from_slice(&payload);
                            pipe.write_all(&frame).is_ok()
                        });
                        if !sent {
                            standby = None;
                        }
                        if sent {
                            used = true;
                            continue;
                        }
                    }
                }
                let _ = spawn_preview(false, &context.path, context.nav_list.as_deref(), false);
            }
        }
        CoUninitialize();
    }
}

pub fn run_broker() -> Result<(), String> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(|e| e.to_string())?;
        if FindWindowW(w!("QuickPeek.Broker.v1"), None).is_ok() {
            return Ok(());
        }
        let instance = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(broker_proc),
            hInstance: instance.into(),
            lpszClassName: w!("QuickPeek.Broker.v1"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class.lpszClassName,
            w!("QuickPeek"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .map_err(|e| e.to_string())?;
        BROKER.store(hwnd.0 as isize, Ordering::Relaxed);
        SetTimer(Some(hwnd), 17, 60_000, None);
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: TRAY,
            hIcon: app_icon()
                .unwrap_or(LoadIconW(None, IDI_APPLICATION).map_err(|e| e.to_string())?),
            ..Default::default()
        };
        let tip: Vec<u16> = format!(
            "QuickPeek v{} · 选中文件，按空格预览",
            env!("CARGO_PKG_VERSION")
        )
        .encode_utf16()
        .take(data.szTip.len() - 1)
        .collect();
        data.szTip[..tip.len()].copy_from_slice(&tip);
        if !Shell_NotifyIconW(NIM_ADD, &data).as_bool() {
            return Err("无法创建托盘图标".into());
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || selection_worker(rx));
        coodesker::start();
        REQUESTS.with(|q| *q.borrow_mut() = Some(tx));
        let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), Some(instance.into()), 0)
            .map_err(|e| e.to_string())?;
        let coodesker_mouse = SetWindowsHookExW(
            WH_MOUSE_LL,
            Some(coodesker::mouse),
            Some(instance.into()),
            0,
        );
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = UnhookWindowsHookEx(hook);
        if let Ok(hook) = coodesker_mouse {
            let _ = UnhookWindowsHookEx(hook);
        }
        REQUESTS.with(|q| q.borrow_mut().take());
        let _ = worker.join();
        trace("broker loop ended and hook removed");
        let _ = Shell_NotifyIconW(NIM_DELETE, &data);
        trace("broker tray removed");
        CoUninitialize();
        Ok(())
    }
}

#[cfg(test)]
mod window_bounds_tests {
    use super::{RECT, cascade_preview, fit_preview};

    #[test]
    fn fits_work_area_at_common_scales_and_desktop_origins() {
        for (w, h) in [
            (1280, 720),
            (1366, 768),
            (1920, 1080),
            (2560, 1440),
            (3840, 2160),
        ] {
            for percent in [100, 125, 150, 175, 200, 250, 300] {
                for (left, top) in [(0, 0), (-w, 0), (0, -h)] {
                    let area = RECT {
                        left,
                        top: top + 40 * percent / 100,
                        right: left + w,
                        bottom: top + h,
                    };
                    let (x, y, width, height) =
                        fit_preview(area, 920 * percent / 100 + 16, 640 * percent / 100 + 48);
                    assert!(
                        x >= area.left
                            && y >= area.top
                            && x + width <= area.right
                            && y + height <= area.bottom
                    );
                    assert!(((x - area.left) - (area.right - x - width)).abs() <= 1);
                    assert!(((y - area.top) - (area.bottom - y - height)).abs() <= 1);
                }
            }
        }
    }

    #[test]
    fn cascades_when_existing_preview_occupies_center() {
        let area = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let (x0, y0, w, h) = cascade_preview(area, 920, 640, 40, &[]);
        assert_eq!((x0, y0, w, h), (500, 200, 920, 640));

        let first = RECT {
            left: x0,
            top: y0,
            right: x0 + w,
            bottom: y0 + h,
        };
        let (x1, y1, _, _) = cascade_preview(area, 920, 640, 40, &[first]);
        assert_eq!((x1, y1), (540, 240));
        assert!(x1 + w <= area.right && y1 + h <= area.bottom);

        let second = RECT {
            left: x1,
            top: y1,
            right: x1 + w,
            bottom: y1 + h,
        };
        let (x2, y2, _, _) = cascade_preview(area, 920, 640, 40, &[first, second]);
        assert_eq!((x2, y2), (580, 280));
        assert!(x2 + w <= area.right && y2 + h <= area.bottom);
    }
}

#[cfg(test)]
mod explorer_live_tests {
    use super::*;
    use std::time::{Duration, Instant};
    use windows::{
        Win32::UI::Shell::{
            EBO_NAVIGATEONCE, ExplorerBrowser, FOLDERSETTINGS, FVM_DETAILS, IExplorerBrowser,
            PropertiesSystem::PSGetPropertyKeyFromName, SBSP_ABSOLUTE, SHCreateItemFromParsingName,
            SORTDIRECTION,
        },
        core::PCWSTR,
    };

    fn pump_messages(duration: Duration) {
        let end = Instant::now() + duration;
        let mut msg = MSG::default();
        while Instant::now() < end {
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    #[test]
    fn real_shell_folder_view_follows_non_alphabetical_sort_and_rejects_missing_selection() {
        let dir = tempfile::Builder::new()
            .prefix("quickpeek-shellview-test-")
            .tempdir()
            .unwrap();
        // Shell returns long paths even when TEMP uses an 8.3 alias.
        let root = crate::core::normalize_path(dir.path());
        let a = root.join("a_small.txt");
        let b = root.join("b_mid.txt");
        let c = root.join("c_large.txt");
        let sub = root.join("z_folder");
        let skip = root.join("d_unknown.bin");
        let missing = root.join("not-in-view.txt");
        std::fs::write(&a, vec![b'a'; 16]).unwrap();
        std::fs::write(&b, vec![b'b'; 2048]).unwrap();
        std::fs::write(&c, vec![b'c'; 65_536]).unwrap();
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(&skip, b"bin").unwrap();

        unsafe {
            let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            assert!(hr == S_OK || hr == S_FALSE || hr == RPC_E_CHANGED_MODE);
            let host = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!(""),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                640,
                480,
                None,
                None,
                None,
                None,
            )
            .expect("create hidden host window");
            struct HostGuard(HWND, Option<IExplorerBrowser>);
            impl Drop for HostGuard {
                fn drop(&mut self) {
                    unsafe {
                        if let Some(eb) = self.1.take() {
                            let _ = eb.Destroy();
                        }
                        let _ = DestroyWindow(self.0);
                    }
                }
            }

            let eb: IExplorerBrowser =
                CoCreateInstance(&ExplorerBrowser, None, CLSCTX_INPROC_SERVER)
                    .expect("create ExplorerBrowser");
            let guard = HostGuard(host, Some(eb.clone()));
            let _ = eb.SetOptions(EBO_NAVIGATEONCE);
            let rect = RECT {
                left: 0,
                top: 0,
                right: 640,
                bottom: 480,
            };
            let fs = FOLDERSETTINGS {
                ViewMode: FVM_DETAILS.0 as u32,
                fFlags: 0,
            };
            eb.Initialize(host, &rect, Some(&fs))
                .expect("Initialize ExplorerBrowser");

            let dir_h = HSTRING::from(root.as_os_str());
            let dir_item: IShellItem =
                SHCreateItemFromParsingName(PCWSTR(dir_h.as_ptr()), None)
                    .expect("SHCreateItemFromParsingName");
            eb.BrowseToObject(&dir_item, SBSP_ABSOLUTE)
                .expect("BrowseToObject");

            let folder_view: IFolderView2 = {
                let deadline = Instant::now() + Duration::from_secs(6);
                loop {
                    pump_messages(Duration::from_millis(50));
                    if let Ok(fv) = eb.GetCurrentView::<IFolderView2>()
                        && fv.ItemCount(SVGIO_ALLVIEW).unwrap_or(0) >= 5
                    {
                        break fv;
                    }
                    assert!(
                        Instant::now() < deadline,
                        "ExplorerBrowser IFolderView2 did not finish populating items"
                    );
                }
            };

            // 1. Sort by Size Descending (non-alphabetical: c_large -> b_mid -> a_small),
            //    verifying real IFolderView2::Items(SVGIO_ALLVIEW | SVGIO_FLAG_VIEWORDER)
            //    skips z_folder and d_unknown.bin and keeps exact visual order.
            let mut size_key = Default::default();
            PSGetPropertyKeyFromName(w!("System.Size"), &mut size_key).expect("System.Size key");
            folder_view
                .SetSortColumns(&[SORTCOLUMN {
                    propkey: size_key,
                    direction: SORTDIRECTION(-1),
                }])
                .expect("SetSortColumns Size DESC");

            let expected_size_desc = vec![
                crate::core::strip_verbatim_prefix(&c),
                crate::core::strip_verbatim_prefix(&b),
                crate::core::strip_verbatim_prefix(&a),
            ];
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                pump_messages(Duration::from_millis(50));
                if folder_view_order(&folder_view, &b).as_ref() == Some(&expected_size_desc) {
                    break;
                }
                if Instant::now() >= deadline {
                    panic!(
                        "Expected size-descending view order {expected_size_desc:?}, got {:?}",
                        folder_view_order(&folder_view, &b)
                    );
                }
            }

            // Missing selected item MUST be rejected (returns None for safe fallback).
            assert!(folder_view_order(&folder_view, &missing).is_none());

            // 2. Flip to Name Ascending (a_small -> b_mid -> c_large) and verify live tracking.
            let mut name_key = Default::default();
            PSGetPropertyKeyFromName(w!("System.ItemNameDisplay"), &mut name_key)
                .expect("System.ItemNameDisplay key");
            folder_view
                .SetSortColumns(&[SORTCOLUMN {
                    propkey: name_key,
                    direction: SORTDIRECTION(1),
                }])
                .expect("SetSortColumns Name ASC");

            let expected_name_asc = vec![
                crate::core::strip_verbatim_prefix(&a),
                crate::core::strip_verbatim_prefix(&b),
                crate::core::strip_verbatim_prefix(&c),
            ];
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                pump_messages(Duration::from_millis(50));
                if folder_view_order(&folder_view, &b).as_ref() == Some(&expected_name_asc) {
                    break;
                }
                if Instant::now() >= deadline {
                    panic!(
                        "Expected name-ascending view order {expected_name_asc:?}, got {:?}",
                        folder_view_order(&folder_view, &b)
                    );
                }
            }

            drop(guard);
        }
    }
}
