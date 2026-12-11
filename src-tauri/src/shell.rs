//! Intégration "shell" : masquer/restaurer la barre des tâches Windows, réserver l'espace du dock
//! (AppBar, comme Cairo Shell / RetroBar), touches système, détection plein écran.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Mutex;
use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, VIRTUAL_KEY,
};
use windows::Win32::UI::Shell::{
    SHAppBarMessage, ABE_BOTTOM, ABM_GETSTATE, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, ABM_SETSTATE,
    ABS_AUTOHIDE, APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowRect, IsWindowVisible, ShowWindow, SW_HIDE, SW_SHOWNOACTIVATE, WM_USER,
};

use crate::win::{class_name, hval, hwnd};

static HIDDEN: AtomicBool = AtomicBool::new(false);
static ORIGINAL_STATE: Mutex<Option<u32>> = Mutex::new(None);
static APPBAR: AtomicIsize = AtomicIsize::new(0);

// ---------- Barre des tâches Windows ----------

unsafe extern "system" fn collect_trays(h: HWND, l: LPARAM) -> BOOL {
    let v = &mut *(l.0 as *mut Vec<HWND>);
    let c = class_name(h);
    if c == "Shell_TrayWnd" || c == "Shell_SecondaryTrayWnd" {
        v.push(h);
    }
    BOOL(1)
}

/// Toutes les barres des tâches (écran principal + écrans secondaires).
pub fn tray_windows() -> Vec<HWND> {
    let mut v: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(collect_trays), LPARAM(&mut v as *mut _ as isize));
    }
    v
}

pub fn primary_tray() -> isize {
    tray_windows().into_iter().find(|h| class_name(*h) == "Shell_TrayWnd").map(hval).unwrap_or(0)
}

fn state_file() -> Option<PathBuf> {
    std::env::var("APPDATA").ok().map(|a| PathBuf::from(a).join("dev.glassdock.app").join("taskbar_state.txt"))
}

fn appbar_data() -> APPBARDATA {
    APPBARDATA { cbSize: std::mem::size_of::<APPBARDATA>() as u32, ..Default::default() }
}

fn get_autohide_state() -> u32 {
    let mut abd = appbar_data();
    unsafe { SHAppBarMessage(ABM_GETSTATE, &mut abd) as u32 }
}

fn set_autohide_state(state: u32) {
    let mut abd = appbar_data();
    abd.hWnd = hwnd(primary_tray());
    abd.lParam = LPARAM(state as isize);
    unsafe { SHAppBarMessage(ABM_SETSTATE, &mut abd) };
}

pub fn is_taskbar_hidden() -> bool {
    HIDDEN.load(Ordering::SeqCst)
}

/// Masque la barre Windows. On passe aussi en "masquage automatique" pour que Windows libère
/// la zone de travail (sinon les fenêtres maximisées laissent un trou en bas).
pub fn hide_taskbar() {
    // Si un fichier d'état existe, GlassDock a planté la dernière fois : l'état d'origine est dedans.
    let saved = state_file().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| t.trim().parse::<u32>().ok());
    let original = saved.unwrap_or_else(get_autohide_state);
    if let Some(f) = state_file() {
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        let _ = std::fs::write(f, original.to_string());
    }
    *ORIGINAL_STATE.lock().unwrap() = Some(original);
    set_autohide_state(original | ABS_AUTOHIDE);
    HIDDEN.store(true, Ordering::SeqCst);
    enforce();
}

/// Appelé en boucle : Windows réaffiche la barre (menu Démarrer, redémarrage d'explorer…).
pub fn enforce() {
    if !HIDDEN.load(Ordering::SeqCst) {
        return;
    }
    for h in tray_windows() {
        unsafe {
            if IsWindowVisible(h).as_bool() {
                let _ = ShowWindow(h, SW_HIDE);
            }
        }
    }
}

/// Réaffiche la barre Windows et remet son état d'origine.
pub fn restore_taskbar() {
    HIDDEN.store(false, Ordering::SeqCst);
    for h in tray_windows() {
        unsafe {
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        }
    }
    let original = ORIGINAL_STATE
        .lock()
        .map(|mut g| g.take())
        .unwrap_or(None)
        .or_else(|| state_file().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| t.trim().parse().ok()));
    if let Some(o) = original {
        set_autohide_state(o);
    }
    if let Some(f) = state_file() {
        let _ = std::fs::remove_file(f);
    }
}

// ---------- AppBar : réserve le bas de l'écran pour le dock ----------

/// Réserve `height` pixels physiques en bas de l'écran. Renvoie le bas utilisable.
pub fn register_appbar(h: HWND, mon: RECT, height: i32) -> i32 {
    let mut abd = appbar_data();
    abd.hWnd = h;
    abd.uCallbackMessage = WM_USER + 0x77;
    unsafe {
        if APPBAR.load(Ordering::SeqCst) != hval(h) {
            SHAppBarMessage(ABM_NEW, &mut abd);
            APPBAR.store(hval(h), Ordering::SeqCst);
        }
        abd.uEdge = ABE_BOTTOM;
        abd.rc = RECT { left: mon.left, right: mon.right, top: mon.bottom - height, bottom: mon.bottom };
        SHAppBarMessage(ABM_QUERYPOS, &mut abd);
        abd.rc.top = abd.rc.bottom - height;
        SHAppBarMessage(ABM_SETPOS, &mut abd);
    }
    abd.rc.bottom
}

/// À appeler après un redémarrage d'explorer.exe : l'enregistrement AppBar est perdu.
pub fn forget_appbar() {
    APPBAR.store(0, Ordering::SeqCst);
}

pub fn unregister_appbar() {
    let h = APPBAR.swap(0, Ordering::SeqCst);
    if h != 0 {
        let mut abd = appbar_data();
        abd.hWnd = hwnd(h);
        unsafe { SHAppBarMessage(ABM_REMOVE, &mut abd) };
    }
}

/// Tout remettre comme avant (sortie normale, Ctrl+C, panique).
pub fn cleanup() {
    unregister_appbar();
    crate::genie::restore_system_animation();
    if HIDDEN.load(Ordering::SeqCst) || state_file().map_or(false, |f| f.exists()) {
        restore_taskbar();
    }
}

// ---------- Écrans ----------

fn monitor_rect(m: windows::Win32::Graphics::Gdi::HMONITOR) -> RECT {
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let _ = GetMonitorInfoW(m, &mut mi);
    }
    mi.rcMonitor
}

pub fn primary_monitor_rect() -> RECT {
    unsafe { monitor_rect(MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY)) }
}

/// Le bureau, la barre des tâches… : pas une "application".
pub fn is_desktop_window(h: HWND) -> bool {
    matches!(class_name(h).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd")
}

/// Fenêtre au premier plan qui couvre tout l'écran du dock (jeu, vidéo, présentation).
pub fn is_fullscreen(fg: HWND, dock: HWND) -> bool {
    if fg.is_invalid() || is_desktop_window(fg) {
        return false;
    }
    unsafe {
        let m = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        if m != MonitorFromWindow(dock, MONITOR_DEFAULTTONEAREST) {
            return false;
        }
        let mr = monitor_rect(m);
        let mut r = RECT::default();
        if GetWindowRect(fg, &mut r).is_err() {
            return false;
        }
        r.left <= mr.left && r.top <= mr.top && r.right >= mr.right && r.bottom >= mr.bottom
    }
}

// ---------- Touches système ----------

fn key(vk: u16, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Envoie une combinaison, ex. [VK_LWIN, 'A'] pour les paramètres rapides.
pub fn send_combo(keys: &[u16]) {
    let mut inputs: Vec<INPUT> = keys.iter().map(|k| key(*k, false)).collect();
    inputs.extend(keys.iter().rev().map(|k| key(*k, true)));
    unsafe {
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

pub const VK_LWIN: u16 = 0x5B;

// ---------- Corbeille ----------

/// Nombre d'éléments dans la corbeille (tous lecteurs).
pub fn recycle_bin_count() -> i64 {
    use windows::Win32::UI::Shell::{SHQueryRecycleBinW, SHQUERYRBINFO};
    let mut info = SHQUERYRBINFO { cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
    unsafe {
        if SHQueryRecycleBinW(windows::core::PCWSTR::null(), &mut info).is_ok() {
            info.i64NumItems
        } else {
            0
        }
    }
}

/// Vide la corbeille (Windows demande confirmation).
pub fn empty_recycle_bin(owner: HWND) {
    use windows::Win32::UI::Shell::SHEmptyRecycleBinW;
    unsafe {
        let _ = SHEmptyRecycleBinW(Some(owner), windows::core::PCWSTR::null(), 0);
    }
}

/// Windows est-il en thème clair pour les applis ?
pub fn system_light_theme() -> bool {
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let mut v: u32 = 0;
    let mut size = 4u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            windows::core::w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            windows::core::w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut v as *mut u32 as *mut std::ffi::c_void),
            Some(&mut size),
        )
        .is_ok()
            && v == 1
    }
}
