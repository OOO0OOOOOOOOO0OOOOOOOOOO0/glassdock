//! Effet verre (flou) + coins arrondis.
//!
//! Pourquoi pas `windowEffects: ["acrylic"]` de Tauri ? Sur Windows 11 22H2+, Tauri utilise le
//! "system backdrop" DWM (DWMSBT_TRANSIENTWINDOW), qui passe en couleur unie dès que la fenêtre
//! n'a pas le focus. Un dock n'a presque jamais le focus : le flou "disparaissait" / clignotait.
//! On utilise donc SetWindowCompositionAttribute (comme TranslucentTB, ExplorerBlurMica, Seelen UI),
//! dont le flou reste actif en permanence, et on rogne les coins pour ne plus voir de rectangle.

use std::ffi::c_void;
use windows::core::{s, w, BOOL};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{
    DwmEnableBlurBehindWindow, DwmSetWindowAttribute, DWM_BB_BLURREGION, DWM_BB_ENABLE, DWM_BLURBEHIND, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{CreateRoundRectRgn, DeleteObject, SetWindowRgn};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};

#[repr(C)]
struct AccentPolicy {
    state: u32,
    flags: u32,
    color: u32, // AABBGGRR
    animation: u32,
}

#[repr(C)]
struct CompositionData {
    attribute: u32,
    data: *mut c_void,
    size: usize,
}

type SwcaFn = unsafe extern "system" fn(HWND, *mut CompositionData) -> BOOL;

const WCA_ACCENT_POLICY: u32 = 19;
const ACCENT_DISABLED: u32 = 0;
const ACCENT_ENABLE_BLURBEHIND: u32 = 3;
const ACCENT_ENABLE_ACRYLICBLURBEHIND: u32 = 4;

/// mode : "acrylic" | "blur" | "none". tint : [r, g, b, a].
pub fn apply_blur(h: HWND, mode: &str, tint: [u8; 4]) {
    unsafe {
        let Ok(user32) = GetModuleHandleW(w!("user32.dll")) else { return };
        let Some(f) = GetProcAddress(user32, s!("SetWindowCompositionAttribute")) else { return };
        let swca: SwcaFn = std::mem::transmute(f);
        let state = match mode {
            "acrylic" => ACCENT_ENABLE_ACRYLICBLURBEHIND,
            "blur" => ACCENT_ENABLE_BLURBEHIND,
            _ => ACCENT_DISABLED,
        };
        // Alpha 0 en acrylique provoque des artefacts : on garde au moins 1.
        let a = tint[3].max(1) as u32;
        let color = (a << 24) | ((tint[2] as u32) << 16) | ((tint[1] as u32) << 8) | tint[0] as u32;
        let mut policy = AccentPolicy { state, flags: 2, color, animation: 0 };
        let mut data = CompositionData {
            attribute: WCA_ACCENT_POLICY,
            data: &mut policy as *mut _ as *mut c_void,
            size: std::mem::size_of::<AccentPolicy>(),
        };
        let _ = swca(h, &mut data);
    }
}

/// Coins arrondis par région, rayon libre (style macOS, ~18 px). Désactive les coins DWM.
pub fn round_region(h: HWND, w: i32, hgt: i32, radius: i32) {
    unsafe {
        let pref = DWMWCP_DONOTROUND;
        let _ = DwmSetWindowAttribute(
            h,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &pref as *const _ as *const c_void,
            std::mem::size_of_val(&pref) as u32,
        );
        let none: u32 = 0xFFFF_FFFE;
        let _ = DwmSetWindowAttribute(h, DWMWA_BORDER_COLOR, &none as *const _ as *const c_void, 4);
        // Le flou / la teinte de SetWindowCompositionAttribute ignorent la région de la fenêtre :
        // leur forme vient de la zone "blur behind" (que Tauri règle sur une région vide).
        let blur = CreateRoundRectRgn(0, 0, w + 1, hgt + 1, radius * 2, radius * 2);
        let bb = DWM_BLURBEHIND {
            dwFlags: DWM_BB_ENABLE | DWM_BB_BLURREGION,
            fEnable: true.into(),
            hRgnBlur: blur,
            fTransitionOnMaximized: false.into(),
        };
        let _ = DwmEnableBlurBehindWindow(h, &bb);
        let _ = DeleteObject(blur.into());
        let rgn = CreateRoundRectRgn(0, 0, w + 1, hgt + 1, radius * 2, radius * 2);
        SetWindowRgn(h, Some(rgn), true);
    }
}

/// Arrondit les coins de la fenêtre (flou compris).
/// Windows 11 : coins DWM natifs, lissés (rayon 8 px). Windows 10 : région arrondie.
/// `w`/`h` = taille physique actuelle de la fenêtre, `radius` en pixels physiques.
pub fn round_corners(h: HWND, w: i32, hgt: i32, radius: i32) {
    unsafe {
        let pref = DWMWCP_ROUND;
        let dwm_ok = DwmSetWindowAttribute(
            h,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &pref as *const _ as *const c_void,
            std::mem::size_of_val(&pref) as u32,
        )
        .is_ok();
        if dwm_ok {
            // Pas de liseré système : la bordure est dessinée en CSS.
            let none: u32 = 0xFFFF_FFFE; // DWMWA_COLOR_NONE
            let _ = DwmSetWindowAttribute(h, DWMWA_BORDER_COLOR, &none as *const _ as *const c_void, 4);
            return;
        }
        let rgn = CreateRoundRectRgn(0, 0, w + 1, hgt + 1, radius * 2, radius * 2);
        // En cas de succès, Windows devient propriétaire de la région (pas de DeleteObject).
        SetWindowRgn(h, Some(rgn), true);
    }
}
