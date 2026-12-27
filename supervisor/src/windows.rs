use crate::config::{parse_hotkey, Layout};
use crate::platform;
use crate::service;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, LoadIconW, PeekMessageW, PostMessageW, RegisterClassW,
    SetForegroundWindow, TrackPopupMenu, TranslateMessage, IDI_APPLICATION, MF_SEPARATOR,
    MF_STRING, MSG, PM_REMOVE, TPM_BOTTOMALIGN, TPM_RIGHTBUTTON, WM_APP, WM_COMMAND,
    WM_CONTEXTMENU, WM_HOTKEY, WM_LBUTTONDBLCLK, WM_NULL, WM_RBUTTONUP, WNDCLASSW, WS_OVERLAPPED,
};

const TRAY_CALLBACK: u32 = WM_APP + 1;
const HOTKEY_ID: i32 = 1;
const MENU_QUICK: usize = 101;
const MENU_FULL: usize = 102;
const MENU_SETTINGS: usize = 103;
const MENU_DATA: usize = 104;
const MENU_EXIT: usize = 105;
const MENU_PET: usize = 106;

struct TrayContext {
    layout: Layout,
}

static TRAY_CONTEXT: OnceLock<Arc<TrayContext>> = OnceLock::new();

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn spawn_tray(layout: Layout) {
    let context = Arc::new(TrayContext { layout });
    if TRAY_CONTEXT.set(context).is_err() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("bot-launcher-tray".into())
        .spawn(|| unsafe {
            run_message_loop();
        });
}

fn spawn_action(layout: Layout, action: &'static str) {
    std::thread::spawn(move || {
        if let Err(error) = service::run_launcher_action(&layout, action, None) {
            service::log_line(&layout, &format!("托盘动作 {action} 失败: {error}"));
        }
    });
}

fn dispatch_menu(id: usize) {
    let Some(context) = TRAY_CONTEXT.get() else {
        return;
    };
    let layout = context.layout.clone();
    match id {
        MENU_QUICK => spawn_action(layout, "toggle-quick"),
        MENU_FULL => spawn_action(layout, "show-full"),
        MENU_SETTINGS => spawn_action(layout, "show-settings"),
        MENU_PET => spawn_action(layout, "toggle-pet"),
        MENU_DATA => {
            let _ = layout.ensure_dirs();
            let _ = std::process::Command::new("explorer.exe")
                .arg(&layout.data_dir)
                .spawn();
        }
        MENU_EXIT => platform::request_local_stop(),
        _ => {}
    }
}

unsafe fn show_menu(hwnd: HWND) {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    let quick = wide("快捷对话");
    let full = wide("完整窗口");
    let settings = wide("设置");
    let pet = wide("切换桌宠");
    let data = wide("打开数据目录");
    let exit = wide("退出 Bot Launcher");
    AppendMenuW(menu, MF_STRING, MENU_QUICK, quick.as_ptr());
    AppendMenuW(menu, MF_STRING, MENU_FULL, full.as_ptr());
    AppendMenuW(menu, MF_STRING, MENU_SETTINGS, settings.as_ptr());
    AppendMenuW(menu, MF_STRING, MENU_PET, pet.as_ptr());
    AppendMenuW(menu, MF_STRING, MENU_DATA, data.as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    AppendMenuW(menu, MF_STRING, MENU_EXIT, exit.as_ptr());
    let mut point = POINT { x: 0, y: 0 };
    GetCursorPos(&mut point);
    SetForegroundWindow(hwnd);
    TrackPopupMenu(
        menu,
        TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
        point.x,
        point.y,
        0,
        hwnd,
        std::ptr::null(),
    );
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_HOTKEY => {
            if let Some(context) = TRAY_CONTEXT.get() {
                spawn_action(context.layout.clone(), "toggle-quick");
            }
            0
        }
        TRAY_CALLBACK => {
            let event = (lparam & 0xFFFF) as u32;
            if event == WM_RBUTTONUP || event == WM_CONTEXTMENU {
                show_menu(hwnd);
            } else if event == WM_LBUTTONDBLCLK {
                if let Some(context) = TRAY_CONTEXT.get() {
                    spawn_action(context.layout.clone(), "toggle-quick");
                }
            }
            0
        }
        WM_COMMAND => {
            let id = (wparam & 0xFFFF) as usize;
            dispatch_menu(id);
            0
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

unsafe fn run_message_loop() {
    let class_name = wide("BotLauncherTrayWindow");
    let title = wide("BotLauncher");
    let hinstance = GetModuleHandleW(std::ptr::null());
    let icon = LoadIconW(std::ptr::null_mut(), IDI_APPLICATION);
    let window_class = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(window_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: icon,
        hCursor: std::ptr::null_mut(),
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: class_name.as_ptr(),
    };
    let _ = RegisterClassW(&window_class);
    let hwnd = CreateWindowExW(
        0,
        class_name.as_ptr(),
        title.as_ptr(),
        WS_OVERLAPPED,
        0,
        0,
        0,
        0,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        hinstance,
        std::ptr::null(),
    );
    if hwnd.is_null() {
        if let Some(context) = TRAY_CONTEXT.get() {
            service::log_line(&context.layout, "创建托盘窗口失败");
        }
        return;
    }
    let hotkey = TRAY_CONTEXT
        .get()
        .and_then(|context| parse_hotkey(&context.layout.hotkey));
    let mut hotkey_registered = false;
    if let Some((mods, key)) = hotkey {
        hotkey_registered = RegisterHotKey(hwnd, HOTKEY_ID, mods, key) != 0;
        if !hotkey_registered {
            if let Some(context) = TRAY_CONTEXT.get() {
                service::log_line(&context.layout, "注册 Windows 全局热键失败");
            }
        }
    }
    let mut icon_data: NOTIFYICONDATAW = std::mem::zeroed();
    icon_data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    icon_data.hWnd = hwnd;
    icon_data.uID = 1;
    icon_data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    icon_data.uCallbackMessage = TRAY_CALLBACK;
    icon_data.hIcon = icon;
    for (index, value) in wide("Bot Launcher").into_iter().take(127).enumerate() {
        icon_data.szTip[index] = value;
    }
    let icon_added = Shell_NotifyIconW(NIM_ADD, &icon_data) != 0;
    let mut message: MSG = std::mem::zeroed();
    while !platform::stop_requested() {
        while PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    if icon_added {
        Shell_NotifyIconW(NIM_DELETE, &icon_data);
    }
    if hotkey_registered {
        UnregisterHotKey(hwnd, HOTKEY_ID);
    }
    DestroyWindow(hwnd);
}
