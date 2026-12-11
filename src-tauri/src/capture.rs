//! Captures de fenêtres (PrintWindow) pour l'animation génie et les vignettes des fenêtres réduites.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, GetMonitorInfoW, MonitorFromWindow,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowPlacement, GetWindowRect, IsHungAppWindow, IsIconic, WINDOWPLACEMENT, WPF_RESTORETOMAXIMIZED,
};

use crate::win::hwnd;

pub struct Capture {
    pub png: Vec<u8>,
    pub rect: RECT, // partie visible de la fenêtre, pixels physiques écran
    pub version: u64,
}

static CAPS: Mutex<Option<HashMap<isize, Capture>>> = Mutex::new(None);
static VERSION: AtomicU64 = AtomicU64::new(1);

const PW_RENDERFULLCONTENT: u32 = 2;

/// Rectangle visible (sans les bordures invisibles de redimensionnement de Windows 10/11).
pub fn visible_rect(v: isize) -> Option<RECT> {
    let h = hwnd(v);
    let mut r = RECT::default();
    unsafe {
        if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut c_void, 16).is_ok()
            && r.right > r.left
        {
            return Some(r);
        }
        GetWindowRect(h, &mut r).ok()?;
    }
    Some(r)
}

/// Capture une fenêtre (même recouverte) et la garde en mémoire, réduite à `max_w` px de large.
pub fn capture(v: isize, max_w: usize) -> bool {
    let h = hwnd(v);
    unsafe {
        if IsIconic(h).as_bool() || IsHungAppWindow(h).as_bool() {
            return false;
        }
        let mut wr = RECT::default();
        if GetWindowRect(h, &mut wr).is_err() {
            return false;
        }
        let Some(vis) = visible_rect(v) else { return false };
        let (w, ht) = (wr.right - wr.left, wr.bottom - wr.top);
        if w <= 0 || ht <= 0 || w > 10_000 || ht > 10_000 {
            return false;
        }
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -ht,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let Ok(dib) = CreateDIBSection(Some(screen), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            return false;
        };
        let old = SelectObject(mem, HGDIOBJ(dib.0));
        let ok = PrintWindow(h, mem, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool();
        let mut result = None;
        if ok && !bits.is_null() {
            let src = std::slice::from_raw_parts(bits as *const u8, (w * ht * 4) as usize);
            // Recadre sur la partie visible.
            let ox = (vis.left - wr.left).clamp(0, w - 1) as usize;
            let oy = (vis.top - wr.top).clamp(0, ht - 1) as usize;
            let cw = ((vis.right - vis.left) as usize).min(w as usize - ox).max(1);
            let ch = ((vis.bottom - vis.top) as usize).min(ht as usize - oy).max(1);
            result = Some(scale_crop(src, w as usize, ox, oy, cw, ch, max_w));
        }
        SelectObject(mem, old);
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);

        let Some((ow, oh, rgba)) = result else { return false };
        // Capture ratée (fenêtre DirectX, etc.) : tout noir.
        if !rgba.chunks(4).step_by(97).any(|p| p[0] > 8 || p[1] > 8 || p[2] > 8) {
            return false;
        }
        let Some(png) = encode_png_fast(ow as u32, oh as u32, &rgba) else { return false };
        let version = VERSION.fetch_add(1, Ordering::SeqCst);
        CAPS.lock().unwrap().get_or_insert_with(HashMap::new).insert(v, Capture { png, rect: vis, version });
        true
    }
}

/// Recadre, convertit BGRA → RGBA opaque et réduit (moyenne 2×2 par échantillon).
fn scale_crop(src: &[u8], stride_px: usize, ox: usize, oy: usize, cw: usize, ch: usize, max_w: usize) -> (usize, usize, Vec<u8>) {
    let f = (cw as f32 / max_w as f32).max(1.0);
    let ow = ((cw as f32 / f) as usize).max(1);
    let oh = ((ch as f32 / f) as usize).max(1);
    let mut out = vec![0u8; ow * oh * 4];
    let px = |x: usize, y: usize| -> [u32; 3] {
        let i = ((oy + y.min(ch - 1)) * stride_px + ox + x.min(cw - 1)) * 4;
        [src[i + 2] as u32, src[i + 1] as u32, src[i] as u32]
    };
    for y in 0..oh {
        for x in 0..ow {
            let sx = (x as f32 * f) as usize;
            let sy = (y as f32 * f) as usize;
            let d = (f / 2.0) as usize;
            let s = [px(sx, sy), px(sx + d, sy), px(sx, sy + d), px(sx + d, sy + d)];
            let o = (y * ow + x) * 4;
            for c in 0..3 {
                out[o + c] = ((s[0][c] + s[1][c] + s[2][c] + s[3][c]) / 4) as u8;
            }
            out[o + 3] = 255;
        }
    }
    (ow, oh, out)
}

fn encode_png_fast(w: u32, h: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut wr = enc.write_header().ok()?;
        wr.write_image_data(rgba).ok()?;
    }
    Some(out)
}

/// URL de la dernière capture et rectangle de la fenêtre au moment de la capture.
pub fn info(v: isize) -> Option<(String, RECT)> {
    let g = CAPS.lock().unwrap();
    let c = g.as_ref()?.get(&v)?;
    Some((format!("{}cap/{}?v={}", crate::icons::URL_BASE, v, c.version), c.rect))
}

pub fn png(v: isize) -> Option<Vec<u8>> {
    CAPS.lock().unwrap().as_ref()?.get(&v).map(|c| c.png.clone())
}

/// Oublie les fenêtres fermées.
pub fn retain(alive: &[isize]) {
    if let Some(m) = CAPS.lock().unwrap().as_mut() {
        m.retain(|h, _| alive.contains(h));
    }
}

/// Où la fenêtre va réapparaître quand on la restaure (pixels physiques écran).
pub fn restore_rect(v: isize) -> Option<RECT> {
    let h = hwnd(v);
    unsafe {
        let mut wp = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        GetWindowPlacement(h, &mut wp).ok()?;
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi);
        if wp.flags.0 & WPF_RESTORETOMAXIMIZED.0 != 0 {
            return Some(mi.rcWork);
        }
        // rcNormalPosition est en coordonnées "zone de travail".
        let r = wp.rcNormalPosition;
        let (dx, dy) = (mi.rcWork.left - mi.rcMonitor.left, mi.rcWork.top - mi.rcMonitor.top);
        Some(RECT { left: r.left + dx, top: r.top + dy, right: r.right + dx, bottom: r.bottom + dy })
    }
}
