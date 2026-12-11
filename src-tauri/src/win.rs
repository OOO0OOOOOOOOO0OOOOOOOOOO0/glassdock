//! Petits utilitaires Win32 partagés.

use std::ffi::c_void;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::Storage::FileSystem::SearchPathW;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetWindowTextW, GetWindowThreadProcessId};

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn hwnd(v: isize) -> HWND {
    HWND(v as *mut c_void)
}

pub fn hval(h: HWND) -> isize {
    h.0 as isize
}

thread_local! {
    static COM: () = unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); };
}

/// Initialise COM (STA) une fois par thread. Nécessaire pour SHGetFileInfo, IShellLink, ShellExecute.
pub fn ensure_com() {
    COM.with(|_| {});
}

pub fn class_name(h: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

pub fn window_title(h: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

pub fn window_pid(h: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    pid
}

pub fn process_path(pid: u32) -> Option<String> {
    unsafe {
        let hp = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(hp, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(hp);
        ok.then(|| String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// Transforme "explorer.exe" en chemin complet via le PATH. Renvoie le chemin tel quel s'il existe déjà.
pub fn resolve_path(p: &str) -> Option<String> {
    if std::path::Path::new(p).is_absolute() {
        return std::path::Path::new(p).exists().then(|| p.to_string());
    }
    let w = wide(p);
    let mut buf = [0u16; 1024];
    let n = unsafe { SearchPathW(PCWSTR::null(), PCWSTR(w.as_ptr()), PCWSTR::null(), Some(&mut buf), None) };
    (n > 0 && (n as usize) < buf.len()).then(|| String::from_utf16_lossy(&buf[..n as usize]))
}

pub fn stem_lower(p: &str) -> String {
    std::path::Path::new(p)
        .file_stem()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}
