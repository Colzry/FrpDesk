//! The GPUI window owns the notification icon. Native callbacks only queue actions.
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::{
    atomic::{AtomicBool, AtomicIsize, Ordering::*},
    Mutex,
};
use windows_sys::Win32::{
    Foundation::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{Shell::*, WindowsAndMessaging::*},
};
static WINDOW: AtomicIsize = AtomicIsize::new(0);
static HIDE: AtomicBool = AtomicBool::new(false);
static ITEMS: Mutex<Vec<(String, bool)>> = Mutex::new(Vec::new());
pub static ACTION: Mutex<Option<(String, bool)>> = Mutex::new(None);
const MSG: u32 = WM_APP + 191;
fn put(out: &mut [u16], s: &str) {
    for (slot, ch) in out.iter_mut().zip(s.encode_utf16()) {
        *slot = ch
    }
    *out.last_mut().unwrap() = 0;
}
fn icon(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut d: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    d.cbSize = std::mem::size_of_val(&d) as u32;
    d.hWnd = hwnd;
    d.uID = 1;
    d
}
pub fn notify(message: &str) {
    let mut d = icon(WINDOW.load(Relaxed));
    if d.hWnd == 0 {
        return;
    }
    d.uFlags = NIF_INFO;
    d.dwInfoFlags = NIIF_WARNING;
    put(&mut d.szInfoTitle, "FrpDesk");
    put(&mut d.szInfo, message);
    unsafe {
        Shell_NotifyIconW(NIM_MODIFY, &d);
    }
}
pub fn set_hide(hide: bool) {
    HIDE.store(hide, Relaxed);
}
pub fn update(items: Vec<(String, bool)>, hide: bool) {
    HIDE.store(hide, Relaxed);
    let mut d = icon(WINDOW.load(Relaxed));
    if d.hWnd == 0 {
        return;
    }
    let mut old = ITEMS.lock().unwrap();
    if *old == items {
        return;
    }
    d.uFlags = NIF_TIP;
    put(
        &mut d.szTip,
        &format!(
            "FrpDesk · {} / {} 运行中",
            items.iter().filter(|i| i.1).count(),
            items.len()
        ),
    );
    *old = items;
    drop(old);
    unsafe {
        Shell_NotifyIconW(NIM_MODIFY, &d);
    }
}
unsafe fn restore(h: HWND) {
    ShowWindow(h, SW_RESTORE);
    SetForegroundWindow(h);
}
unsafe extern "system" fn callback(
    h: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if msg == MSG {
        match l as u32 {
            WM_LBUTTONUP => restore(h),
            WM_RBUTTONUP => {
                let menu = CreatePopupMenu();
                if menu == 0 {
                    return 0;
                }
                let add = |id: usize, label: &str| {
                    let s: Vec<_> = label.encode_utf16().chain([0]).collect();
                    AppendMenuW(menu, MF_STRING, id, s.as_ptr());
                };
                add(1, "显示 FrpDesk");
                let list = ITEMS.lock().unwrap().clone();
                for (i, (name, live)) in list.iter().enumerate() {
                    add(
                        10 + i,
                        &format!("{}  {}", if *live { "停止" } else { "启动" }, name),
                    )
                }
                add(2, "退出 FrpDesk");
                let mut p = POINT { x: 0, y: 0 };
                GetCursorPos(&mut p);
                SetForegroundWindow(h);
                let choice = TrackPopupMenu(
                    menu,
                    TPM_RETURNCMD | TPM_RIGHTBUTTON,
                    p.x,
                    p.y,
                    0,
                    h,
                    std::ptr::null(),
                );
                DestroyMenu(menu);
                match choice {
                    1 => restore(h),
                    2 => {
                        HIDE.store(false, Relaxed);
                        PostMessageW(h, WM_CLOSE, 0, 0);
                    }
                    k if k >= 10 => {
                        if let Some((n, r)) = list.get(k as usize - 10) {
                            *ACTION.lock().unwrap() = Some((n.clone(), !*r));
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        return 0;
    }
    if WINDOW.load(Relaxed) != 0
        && HIDE.load(Relaxed)
        && (msg == WM_CLOSE || msg == WM_SYSCOMMAND && w & 0xfff0 == SC_MINIMIZE as usize)
    {
        ShowWindow(h, SW_HIDE);
        return 0;
    }
    if msg == WM_NCDESTROY {
        Shell_NotifyIconW(NIM_DELETE, &icon(h));
        WINDOW.store(0, Relaxed);
        RemoveWindowSubclass(h, Some(callback), 1);
    }
    DefSubclassProc(h, msg, w, l)
}
pub fn attach(window: &gpui::Window) {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(win) = handle.as_raw() else {
        return;
    };
    unsafe {
        let h = win.hwnd.get();
        let mut d = icon(h);
        d.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        d.uCallbackMessage = MSG;
        d.hIcon = LoadIconW(GetModuleHandleW(std::ptr::null()), 1usize as _);
        if d.hIcon == 0 {
            d.hIcon = LoadIconW(0, IDI_APPLICATION);
        }
        put(&mut d.szTip, "FrpDesk");
        if SetWindowSubclass(h, Some(callback), 1, 0) != 0 && Shell_NotifyIconW(NIM_ADD, &d) != 0 {
            WINDOW.store(h, Relaxed);
        }
    }
}
