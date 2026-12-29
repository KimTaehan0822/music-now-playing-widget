//! The tray icon is the app's only window: open settings, copy the widget URL, restart, quit.

use crate::APP_NAME;
use std::cell::{Cell, OnceCell};
use windows::Win32::Foundation::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, Result, w};

const TRAY_EVENT: u32 = WM_APP + 1;
const OPEN: usize = 1;
const COPY: usize = 2;
const RESTART: usize = 3;
const QUIT: usize = 4;

struct Tray {
    settings_url: String,
    widget_url: String,
    /// A text in the current language; asked each time, so a language change needs no update here.
    text: Box<dyn Fn(&str) -> String>,
    icon: HICON,
    taskbar_created: u32,
}

thread_local! {
    static TRAY: OnceCell<Tray> = const { OnceCell::new() };
    static RESTART_PICKED: Cell<bool> = const { Cell::new(false) };
}

/// Shows the icon until the user quits. True when they picked "Restart".
pub fn run(settings_url: String, widget_url: String, text: impl Fn(&str) -> String + 'static) -> Result<bool> {
    unsafe {
        let module: HINSTANCE = GetModuleHandleW(None)?.into();
        let icon = LoadImageW(Some(module), PCWSTR(1 as _), IMAGE_ICON, GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON), LR_DEFAULTCOLOR)
            .map(|h| HICON(h.0))
            .or_else(|_| LoadIconW(None, IDI_APPLICATION))?;
        // Explorer sends this to every window when the taskbar (re)starts.
        let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
        TRAY.with(|t| t.set(Tray { settings_url, widget_url, text: Box::new(text), icon, taskbar_created }).ok());

        let class = WNDCLASSW { lpfnWndProc: Some(on_message), hInstance: module, lpszClassName: w!("MusicNowPlayingWidget"), ..Default::default() };
        RegisterClassW(&class);
        let window =
            CreateWindowExW(WINDOW_EX_STYLE(0), class.lpszClassName, &HSTRING::from(APP_NAME), WS_OVERLAPPED, 0, 0, 0, 0, None, None, Some(module), None)?;
        add_icon(window);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            DispatchMessageW(&msg);
        }
    }
    Ok(RESTART_PICKED.get())
}

/// Opens a web page or starts a program. The new process gets none of our handles, so it can't keep the port busy.
pub fn open(target: &str, args: &str) {
    unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(target), &HSTRING::from(args), None, SW_SHOWNORMAL) };
}

unsafe extern "system" fn on_message(window: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        TRAY_EVENT => match lparam.0 as u32 {
            WM_RBUTTONUP => show_menu(window),
            WM_LBUTTONDBLCLK => with_tray(|t| open(&t.settings_url, "")),
            _ => {}
        },
        WM_CLOSE => {
            let _ = unsafe { DestroyWindow(window) };
        }
        WM_DESTROY => unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &icon_data(window));
            PostQuitMessage(0);
        },
        _ => {
            let mut is_taskbar = false;
            with_tray(|t| is_taskbar = msg == t.taskbar_created);
            if !is_taskbar {
                return unsafe { DefWindowProcW(window, msg, wparam, lparam) };
            }
            add_icon(window);
        }
    }
    LRESULT(0)
}

fn with_tray(f: impl FnOnce(&Tray)) {
    TRAY.with(|t| t.get().map(f));
}

fn icon_data(window: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: window, uID: 1, ..Default::default() }
}

fn copy_text<const N: usize>(to: &mut [u16; N], text: &str) {
    for (to, c) in to[..N - 1].iter_mut().zip(text.encode_utf16()) {
        *to = c;
    }
}

fn add_icon(window: HWND) {
    let mut data = icon_data(window);
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    data.uCallbackMessage = TRAY_EVENT;
    with_tray(|t| data.hIcon = t.icon);
    copy_text(&mut data.szTip, APP_NAME);
    let _ = unsafe { Shell_NotifyIconW(NIM_ADD, &data) }; // no taskbar yet: TaskbarCreated tries again
}

fn show_menu(window: HWND) {
    let mut picked = 0;
    with_tray(|t| unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        for (id, key) in [(OPEN, "tray.openSettings"), (COPY, "tray.copyWidgetUrl"), (0, ""), (RESTART, "tray.restart"), (QUIT, "tray.quit")] {
            let _ = match id {
                0 => AppendMenuW(menu, MF_SEPARATOR, 0, None),
                _ => AppendMenuW(menu, MF_STRING, id, &HSTRING::from((t.text)(key))),
            };
        }
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        let _ = SetForegroundWindow(window); // or the menu stays open when the user clicks elsewhere
        picked = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, at.x, at.y, None, window, None).0 as usize;
        let _ = DestroyMenu(menu);
    });
    match picked {
        OPEN => with_tray(|t| open(&t.settings_url, "")),
        COPY => with_tray(|t| {
            if copy_to_clipboard(window, &t.widget_url).is_ok() {
                balloon(window, &(t.text)("tray.urlCopied"));
            }
        }),
        RESTART | QUIT => {
            RESTART_PICKED.set(picked == RESTART);
            let _ = unsafe { DestroyWindow(window) };
        }
        _ => {}
    }
}

fn balloon(window: HWND, text: &str) {
    let mut data = icon_data(window);
    data.uFlags = NIF_INFO;
    data.dwInfoFlags = NIIF_INFO;
    copy_text(&mut data.szInfoTitle, APP_NAME);
    copy_text(&mut data.szInfo, text);
    let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
}

fn copy_to_clipboard(window: HWND, text: &str) -> Result<()> {
    let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
    unsafe {
        OpenClipboard(Some(window))?;
        let copied = EmptyClipboard().and_then(|_| {
            let memory = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2)?;
            let to = GlobalLock(memory).cast::<u16>();
            if to.is_null() {
                return Err(windows::core::Error::from_thread());
            }
            to.copy_from_nonoverlapping(wide.as_ptr(), wide.len());
            let _ = GlobalUnlock(memory);
            SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(memory.0))) // the clipboard owns the memory now
        });
        let _ = CloseClipboard();
        copied.map(|_| ())
    }
}
