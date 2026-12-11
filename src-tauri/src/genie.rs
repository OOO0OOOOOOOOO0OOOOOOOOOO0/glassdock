//! Effet génie : on coupe l'animation de réduction de Windows (le temps que GlassDock tourne),
//! on détecte les réductions de fenêtres (SetWinEventHook) et le dock rejoue l'animation lui-même,
//! dans la fenêtre transparente plein écran « fx ».

use std::collections::HashSet;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, SystemParametersInfoW, TranslateMessage, ANIMATIONINFO,
    EVENT_SYSTEM_MINIMIZESTART, MSG, SPI_GETANIMATION, SPI_SETANIMATION, SPIF_SENDCHANGE,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
};

/// Fenêtres réduites dont l'animation génie reste à jouer.
static PENDING: Mutex<Option<HashSet<isize>>> = Mutex::new(None);
pub static WAKE: AtomicBool = AtomicBool::new(false);
static DISABLED_BY_US: AtomicBool = AtomicBool::new(false);

fn state_file() -> Option<PathBuf> {
    std::env::var("APPDATA").ok().map(|a| PathBuf::from(a).join("dev.glassdock.app").join("anim_state.txt"))
}

fn get_min_animate() -> Option<i32> {
    let mut ai = ANIMATIONINFO { cbSize: std::mem::size_of::<ANIMATIONINFO>() as u32, iMinAnimate: 0 };
    unsafe {
        SystemParametersInfoW(
            SPI_GETANIMATION,
            ai.cbSize,
            Some(&mut ai as *mut _ as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .ok()?;
    }
    Some(ai.iMinAnimate)
}

fn set_min_animate(v: i32) {
    let mut ai = ANIMATIONINFO { cbSize: std::mem::size_of::<ANIMATIONINFO>() as u32, iMinAnimate: v };
    unsafe {
        // Sans SPIF_UPDATEINIFILE : le réglage n'est pas écrit dans le profil, il revient au redémarrage.
        let _ = SystemParametersInfoW(SPI_SETANIMATION, ai.cbSize, Some(&mut ai as *mut _ as *mut c_void), SPIF_SENDCHANGE);
    }
}

/// Coupe l'animation de réduction/agrandissement de Windows (sinon elle se superpose au génie).
pub fn disable_system_animation() {
    let saved = state_file().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| t.trim().parse::<i32>().ok());
    let Some(original) = saved.or_else(get_min_animate) else { return };
    if let Some(f) = state_file() {
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        let _ = std::fs::write(f, original.to_string());
    }
    if original != 0 {
        set_min_animate(0);
    }
    DISABLED_BY_US.store(true, Ordering::SeqCst);
}

/// Remet l'animation d'origine (aussi appelé par `--restore-taskbar` et après un plantage).
pub fn restore_system_animation() {
    let saved = state_file().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| t.trim().parse::<i32>().ok());
    if let Some(v) = saved {
        set_min_animate(v);
    }
    if let Some(f) = state_file() {
        let _ = std::fs::remove_file(f);
    }
    DISABLED_BY_US.store(false, Ordering::SeqCst);
}

unsafe extern "system" fn on_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    h: HWND,
    id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if event == EVENT_SYSTEM_MINIMIZESTART && id_object == 0 && !h.is_invalid() {
        PENDING.lock().unwrap().get_or_insert_with(HashSet::new).insert(h.0 as isize);
        WAKE.store(true, Ordering::SeqCst);
    }
}

/// Démarre l'écoute des réductions de fenêtres (thread dédié avec sa boucle de messages).
pub fn start_hook() {
    std::thread::spawn(|| unsafe {
        let hook = SetWinEventHook(
            EVENT_SYSTEM_MINIMIZESTART,
            EVENT_SYSTEM_MINIMIZESTART,
            None,
            Some(on_event),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        if hook.is_invalid() {
            eprintln!("GlassDock : SetWinEventHook a échoué, pas d'effet génie à la réduction.");
            return;
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
}

/// Fenêtres réduites depuis le dernier appel.
pub fn take_pending() -> Vec<isize> {
    PENDING.lock().unwrap().take().map(|s| s.into_iter().collect()).unwrap_or_default()
}
