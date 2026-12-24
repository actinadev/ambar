//! The few Windows calls the program makes itself: its console, notifications, the foreground.

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Storage::FileSystem::{FILE_TYPE_UNKNOWN, GetFileType};
use windows::Win32::System::Console::{AllocConsole, GetConsoleProcessList, GetConsoleWindow, GetStdHandle};
use windows::Win32::System::Console::{STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{DefSubclassProc, NOTIFYICONDATAW, SetWindowSubclass, Shell_NotifyIconW};
use windows::Win32::UI::Shell::{NIF_INFO, NIIF_LARGE_ICON, NIIF_NONE, NIIF_USER, NIM_MODIFY, NIN_BALLOONUSERCLICK};
use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, GetSystemMetrics, HICON, IMAGE_ICON, LR_DEFAULTCOLOR};
use windows::Win32::UI::WindowsAndMessaging::{LoadImageW, SM_CXICON, SM_CYICON};
use windows::core::PCWSTR;

/// Opens a file with its default program, as a double click does. False when Windows knows none or
/// refuses. The caller decides what may be opened: for a program or a script this runs it.
pub fn open_file(file: &std::path::Path) -> bool {
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, w};
    let file = HSTRING::from(file.as_os_str());
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let r = ShellExecuteW(None, w!("open"), &file, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
        if com.is_ok() {
            CoUninitialize();
        }
        // An error is a number up to 32.
        r.0 as usize > 32
    }
}

/// Processes sharing our console; 0 without one.
fn console_users() -> u32 {
    let mut ids = [0u32; 4];
    unsafe { GetConsoleProcessList(&mut ids) }
}

/// Whether anything would receive what we print, or give us input.
fn has_std_handles() -> bool {
    [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE]
        .into_iter()
        .any(|h| unsafe { GetStdHandle(h).is_ok_and(|h| !h.is_invalid() && GetFileType(h) != FILE_TYPE_UNKNOWN) })
}

/// Opens a console window if nothing would receive our output: for a command started without any
/// console or pipe (`ambar host` from its Startup shortcut), as Windows always did, and for the app
/// when it has something to say. (The manifest keeps Windows from opening one by itself, because the
/// app needs none.)
pub fn ensure_console() {
    if console_users() == 0 && !has_std_handles() {
        let _ = unsafe { AllocConsole() };
    }
}

/// Windows before 11 24H2 opens a console for a double-clicked console program. When this is one
/// (nobody else uses it), starts the program again without a console; the caller then ends.
pub fn leave_own_console() -> bool {
    use std::io::IsTerminal;
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    if console_users() != 1 || unsafe { GetConsoleWindow() }.is_invalid() || !std::io::stdout().is_terminal() {
        return false;
    }
    let Ok(exe) = std::env::current_exe() else { return false };
    std::process::Command::new(exe).args(std::env::args_os().skip(1)).creation_flags(DETACHED_PROCESS).spawn().is_ok()
}

pub fn allow_foreground(pid: u32) {
    let _ = unsafe { AllowSetForegroundWindow(pid) };
}

/// Whether Windows itself speaks Turkish to this user.
pub fn turkish() -> bool {
    const LANG_TURKISH: u16 = 0x1F;
    (unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() }) & 0x3FF == LANG_TURKISH
}

fn copy_wide(to: &mut [u16], s: &str) {
    let mut n = 0;
    for c in s.chars() {
        let mut buf = [0u16; 2];
        let w = c.encode_utf16(&mut buf);
        if n + w.len() >= to.len() {
            break;
        }
        to[n..n + w.len()].copy_from_slice(w);
        n += w.len();
    }
}

/// The program's own icon (see build.rs) at the size notifications use.
fn large_icon() -> HICON {
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else { return HICON::default() };
        let (w, h) = (GetSystemMetrics(SM_CXICON), GetSystemMetrics(SM_CYICON));
        LoadImageW(Some(module.into()), PCWSTR(1 as _), IMAGE_ICON, w, h, LR_DEFAULTCOLOR).map(|h| HICON(h.0)).unwrap_or_default()
    }
}

/// Notifications of the icon in the notification area.
pub struct Balloon {
    hwnd: HWND,
    id: u32,
    icon: HICON,
}

impl Balloon {
    /// `hwnd` belongs to the tray icon, whose number is not public: the one Windows accepts is ours.
    /// `on_click` runs when the person clicks a notification.
    pub fn new(hwnd: *mut std::ffi::c_void, on_click: Box<dyn Fn()>) -> Option<Balloon> {
        let hwnd = HWND(hwnd);
        let id = (1..64).find(|id| {
            let nid = NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: hwnd, uID: *id, ..Default::default() };
            unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) }.as_bool()
        })?;
        // Lives as long as the program, like the icon.
        let data = Box::into_raw(Box::new(on_click)) as usize;
        let _ = unsafe { SetWindowSubclass(hwnd, Some(balloon_proc), 0xA3BA, data) };
        Some(Balloon { hwnd, id, icon: large_icon() })
    }

    /// Returns whether Windows took it.
    pub fn show(&self, title: &str, body: &str) -> bool {
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: self.id,
            uFlags: NIF_INFO,
            dwInfoFlags: if self.icon.is_invalid() { NIIF_NONE } else { NIIF_USER | NIIF_LARGE_ICON },
            hBalloonIcon: self.icon,
            ..Default::default()
        };
        copy_wide(&mut nid.szInfoTitle, title);
        copy_wide(&mut nid.szInfo, if body.is_empty() { " " } else { body });
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) }.as_bool()
    }
}

unsafe extern "system" fn balloon_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, data: usize) -> LRESULT {
    // Only messages of the icon carry this value there, and only when a notification was clicked.
    const WM_USER: u32 = 0x400;
    if msg > WM_USER && lp.0 as u32 & 0xFFFF == NIN_BALLOONUSERCLICK {
        unsafe { (*(data as *const Box<dyn Fn()>))() };
    }
    unsafe { DefSubclassProc(hwnd, msg, wp, lp) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_are_cut_between_characters() {
        let mut b = [7u16; 5];
        copy_wide(&mut b, "ab");
        assert_eq!(b[..2], [97, 98]);
        let mut b = [0u16; 4];
        copy_wide(&mut b, "aa\u{1F600}"); // two units would fill the place of the final zero
        assert_eq!(b, [97, 97, 0, 0]);
    }
}
