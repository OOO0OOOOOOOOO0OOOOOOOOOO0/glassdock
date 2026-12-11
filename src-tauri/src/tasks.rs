//! Fenêtres ouvertes (ce qu'affiche la barre des tâches), avec les mêmes règles que
//! RetroBar / ManagedShell : visibles, sans propriétaire, pas d'outil, pas "cloaked".

use std::collections::HashMap;
use std::sync::Mutex;
use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumChildWindows, EnumWindows, GetForegroundWindow, GetWindow, GetWindowLongPtrW,
    GetWindowTextLengthW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, PostMessageW, SetForegroundWindow,
    ShowWindow, SwitchToThisWindow, GWL_EXSTYLE, GW_OWNER, SC_MINIMIZE, SW_RESTORE, WM_CLOSE, WM_SYSCOMMAND,
    WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

use crate::win::{class_name, hval, hwnd, process_path, window_pid, window_title};

#[derive(Clone, Debug, PartialEq)]
pub struct Win {
    pub hwnd: isize,
    pub title: String,
    pub exe: String,
    pub minimized: bool,
}

// Les applis UWP minimisées perdent leur fenêtre enfant : on mémorise leur vrai exécutable.
static UWP_EXE: Mutex<Option<HashMap<isize, String>>> = Mutex::new(None);

unsafe extern "system" fn collect(h: HWND, l: LPARAM) -> BOOL {
    (*(l.0 as *mut Vec<HWND>)).push(h);
    BOOL(1)
}

fn is_task_window(h: HWND) -> bool {
    unsafe {
        if !IsWindowVisible(h).as_bool() || GetWindowTextLengthW(h) == 0 {
            return false;
        }
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        let app_window = ex & WS_EX_APPWINDOW.0 != 0;
        if !app_window {
            if ex & WS_EX_TOOLWINDOW.0 != 0 || ex & WS_EX_NOACTIVATE.0 != 0 {
                return false;
            }
            if GetWindow(h, GW_OWNER).map_or(false, |o| !o.is_invalid()) {
                return false;
            }
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4);
        if cloaked != 0 {
            return false;
        }
    }
    !matches!(
        class_name(h).as_str(),
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Windows.UI.Core.CoreWindow"
    )
}

/// Exécutable réel d'une fenêtre (gère ApplicationFrameHost des applis UWP).
fn real_exe(h: HWND, pid: u32) -> Option<String> {
    let exe = process_path(pid)?;
    if !exe.to_lowercase().ends_with("applicationframehost.exe") {
        return Some(exe);
    }
    let mut kids: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumChildWindows(Some(h), Some(collect), LPARAM(&mut kids as *mut _ as isize));
    }
    let mut cache = UWP_EXE.lock().unwrap();
    let cache = cache.get_or_insert_with(HashMap::new);
    if let Some(child_exe) = kids.into_iter().map(window_pid).find(|p| *p != pid).and_then(process_path) {
        cache.insert(hval(h), child_exe.clone());
        return Some(child_exe);
    }
    Some(cache.get(&hval(h)).cloned().unwrap_or(exe))
}

/// Fenêtres d'applications, dans l'ordre Z (la plus récente d'abord).
pub fn enumerate(own_pid: u32) -> Vec<Win> {
    let mut all: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&mut all as *mut _ as isize));
    }
    all.into_iter()
        .filter(|h| is_task_window(*h))
        .filter_map(|h| {
            let pid = window_pid(h);
            if pid == own_pid {
                return None;
            }
            Some(Win {
                hwnd: hval(h),
                title: window_title(h),
                exe: real_exe(h, pid)?,
                minimized: unsafe { IsIconic(h).as_bool() },
            })
        })
        .collect()
}

/// Met une fenêtre au premier plan de façon fiable (restaure si minimisée).
pub fn activate(v: isize) {
    let h = hwnd(v);
    unsafe {
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        }
        if SetForegroundWindow(h).as_bool() && GetForegroundWindow() == h {
            return;
        }
        // Contournement classique des restrictions de SetForegroundWindow.
        let fg = GetForegroundWindow();
        let fg_thread = GetWindowThreadProcessId(fg, None);
        let me = GetCurrentThreadId();
        let attached = fg_thread != 0 && fg_thread != me && AttachThreadInput(me, fg_thread, true).as_bool();
        let _ = BringWindowToTop(h);
        let _ = SetForegroundWindow(h);
        if attached {
            let _ = AttachThreadInput(me, fg_thread, false);
        }
        if GetForegroundWindow() != h {
            SwitchToThisWindow(h, true);
        }
    }
}

pub fn minimize(v: isize) {
    unsafe {
        let _ = PostMessageW(Some(hwnd(v)), WM_SYSCOMMAND, WPARAM(SC_MINIMIZE as usize), LPARAM(0));
    }
}

pub fn close(v: isize) {
    unsafe {
        let _ = PostMessageW(Some(hwnd(v)), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
}
