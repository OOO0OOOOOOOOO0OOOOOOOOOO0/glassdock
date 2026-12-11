//! Icônes : système (exe, .lnk, dossiers), fichiers PNG (macOSicons, icônes perso), icônes de stock
//! (corbeille). Servies au WebView par le protocole local `gdicon` (pas de data-URL géantes à chaque mise à jour).

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::Path;
use std::sync::Mutex;
use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Graphics::Gdi::{
    DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HBITMAP, HGDIOBJ,
};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, FILE_FLAGS_AND_ATTRIBUTES,
};
use windows::Win32::System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ};
use windows::Win32::UI::Controls::{IImageList, ILD_TRANSPARENT};
use windows::Win32::UI::Shell::{
    IShellLinkW, SHGetFileInfoW, SHGetImageList, SHGetStockIconInfo, ShellLink, SHFILEINFOW, SHGFI_SYSICONINDEX,
    SHGSI_SYSICONINDEX, SHIL_EXTRALARGE, SHIL_JUMBO, SHSTOCKICONID, SHSTOCKICONINFO,
};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};

use crate::win::{ensure_com, resolve_path, wide};

/// Adresse du protocole local sous Windows (WebView2) : gdicon://… devient http://gdicon.localhost/…
pub const URL_BASE: &str = "http://gdicon.localhost/";

/// id -> octets PNG
static STORE: Mutex<Option<HashMap<String, Vec<u8>>>> = Mutex::new(None);
/// clé (chemin, stock…) -> URL (ou None si pas d'icône)
static CACHE: Mutex<Option<HashMap<String, Option<String>>>> = Mutex::new(None);
static NAMES: Mutex<Option<HashMap<String, Option<String>>>> = Mutex::new(None);

fn fnv(s: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h = (h ^ b as u64).wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

fn cached(key: &str, make: impl FnOnce() -> Option<Vec<u8>>) -> Option<String> {
    if let Some(v) = CACHE.lock().unwrap().get_or_insert_with(HashMap::new).get(key) {
        return v.clone();
    }
    let url = make().map(|png| {
        let id = fnv(key);
        STORE.lock().unwrap().get_or_insert_with(HashMap::new).insert(id.clone(), png);
        format!("{URL_BASE}i/{id}.png")
    });
    CACHE.lock().unwrap().get_or_insert_with(HashMap::new).insert(key.to_string(), url.clone());
    url
}

/// Icône système d'un fichier / exe / raccourci / dossier.
pub fn system_icon_url(path: &str) -> Option<String> {
    if path.is_empty() {
        return None;
    }
    cached(&format!("sys:{}", path.to_lowercase()), || {
        ensure_com();
        let full = resolve_path(path).unwrap_or_else(|| path.to_string());
        let (w, h, px) = extract(&full)?;
        encode_png(w, h, &px)
    })
}

/// Icône PNG sur disque (macOSicons, dossier d'icônes perso). Rechargée si le fichier change.
pub fn file_icon_url(path: &Path) -> Option<String> {
    let mtime = std::fs::metadata(path).ok()?.modified().ok()?;
    let key = format!("file:{}:{:?}", path.display(), mtime);
    cached(&key, || std::fs::read(path).ok())
}

/// Icône de stock Windows (ex. corbeille vide / pleine).
pub fn stock_icon_url(id: i32) -> Option<String> {
    cached(&format!("stock:{id}"), || unsafe {
        ensure_com();
        let mut sii = SHSTOCKICONINFO { cbSize: std::mem::size_of::<SHSTOCKICONINFO>() as u32, ..Default::default() };
        SHGetStockIconInfo(SHSTOCKICONID(id), SHGSI_SYSICONINDEX, &mut sii).ok()?;
        let (w, h, px) = from_index(sii.iSysImageIndex)?;
        encode_png(w, h, &px)
    })
}

/// Réponse du protocole gdicon : `i/<id>.png` (icônes) ou `cap/<hwnd>` (captures de fenêtres).
pub fn serve(path: &str) -> Option<Vec<u8>> {
    let path = path.trim_start_matches('/');
    if let Some(id) = path.strip_prefix("i/").and_then(|p| p.strip_suffix(".png")) {
        return STORE.lock().unwrap().as_ref()?.get(id).cloned();
    }
    if let Some(h) = path.strip_prefix("cap/") {
        return crate::capture::png(h.split('?').next()?.parse().ok()?);
    }
    None
}

fn extract(path: &str) -> Option<(u32, u32, Vec<u8>)> {
    let wp = wide(path);
    let mut info = SHFILEINFOW::default();
    let r = unsafe {
        SHGetFileInfoW(
            PCWSTR(wp.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_SYSICONINDEX,
        )
    };
    if r == 0 {
        return None;
    }
    from_index(info.iIcon)
}

fn from_index(index: i32) -> Option<(u32, u32, Vec<u8>)> {
    // 256 px si l'icône existe vraiment en grand (réduite à 128), sinon 48 px.
    if let Some(big) = from_image_list(SHIL_JUMBO as i32, index) {
        if big.0 == 256 && !fits_in(&big.2, 256, 48) {
            return Some((128, 128, downscale(&big.2, 256, 2)));
        }
    }
    from_image_list(SHIL_EXTRALARGE as i32, index)
}

fn from_image_list(list: i32, index: i32) -> Option<(u32, u32, Vec<u8>)> {
    unsafe {
        let il: IImageList = SHGetImageList(list).ok()?;
        let hicon = il.GetIcon(index, ILD_TRANSPARENT.0 as u32).ok()?;
        let r = hicon_to_rgba(hicon);
        let _ = DestroyIcon(hicon);
        r
    }
}

fn dib_bits(hdc: windows::Win32::Graphics::Gdi::HDC, bmp: HBITMAP, w: i32, h: i32) -> Vec<u8> {
    let mut bi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // de haut en bas
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut px = vec![0u8; (w * h * 4) as usize];
    unsafe {
        GetDIBits(hdc, bmp, 0, h as u32, Some(px.as_mut_ptr() as *mut c_void), &mut bi, DIB_RGB_COLORS);
    }
    px
}

unsafe fn hicon_to_rgba(hicon: HICON) -> Option<(u32, u32, Vec<u8>)> {
    let mut ii = ICONINFO::default();
    GetIconInfo(hicon, &mut ii).ok()?;
    let (color, mask) = (ii.hbmColor, ii.hbmMask);
    let cleanup = || {
        let _ = DeleteObject(HGDIOBJ(color.0));
        let _ = DeleteObject(HGDIOBJ(mask.0));
    };
    if color.is_invalid() {
        cleanup();
        return None;
    }
    let mut bm = BITMAP::default();
    GetObjectW(HGDIOBJ(color.0), std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut c_void));
    let (w, h) = (bm.bmWidth, bm.bmHeight);
    if w <= 0 || h <= 0 {
        cleanup();
        return None;
    }
    let hdc = GetDC(None);
    let mut px = dib_bits(hdc, color, w, h);
    // Vieilles icônes sans canal alpha : la transparence est dans le masque.
    if !px.chunks(4).any(|p| p[3] != 0) {
        let m = dib_bits(hdc, mask, w, h);
        for (p, mp) in px.chunks_mut(4).zip(m.chunks(4)) {
            p[3] = if mp[0] == 0 { 255 } else { 0 };
        }
    }
    ReleaseDC(None, hdc);
    cleanup();
    for p in px.chunks_mut(4) {
        p.swap(0, 2); // BGRA -> RGBA
    }
    Some((w as u32, h as u32, px))
}

fn fits_in(px: &[u8], size: usize, limit: usize) -> bool {
    for y in 0..size {
        for x in 0..size {
            if (x >= limit || y >= limit) && px[(y * size + x) * 4 + 3] != 0 {
                return false;
            }
        }
    }
    true
}

fn downscale(src: &[u8], size: usize, f: usize) -> Vec<u8> {
    let d = size / f;
    let mut out = vec![0u8; d * d * 4];
    for y in 0..d {
        for x in 0..d {
            let (mut r, mut g, mut b, mut a) = (0u32, 0u32, 0u32, 0u32);
            for yy in 0..f {
                for xx in 0..f {
                    let i = ((y * f + yy) * size + x * f + xx) * 4;
                    let pa = src[i + 3] as u32;
                    r += src[i] as u32 * pa;
                    g += src[i + 1] as u32 * pa;
                    b += src[i + 2] as u32 * pa;
                    a += pa;
                }
            }
            let o = (y * d + x) * 4;
            if a > 0 {
                out[o] = (r / a) as u8;
                out[o + 1] = (g / a) as u8;
                out[o + 2] = (b / a) as u8;
            }
            out[o + 3] = (a / (f * f) as u32) as u8;
        }
    }
    out
}

fn encode_png(w: u32, h: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().ok()?;
        wr.write_image_data(rgba).ok()?;
    }
    Some(out)
}

/// "Google Chrome" plutôt que "chrome" (FileDescription de l'exécutable).
pub fn display_name(exe: &str) -> Option<String> {
    let key = exe.to_lowercase();
    if let Some(v) = NAMES.lock().unwrap().get_or_insert_with(HashMap::new).get(&key) {
        return v.clone();
    }
    let v = file_description(exe);
    NAMES.lock().unwrap().get_or_insert_with(HashMap::new).insert(key, v.clone());
    v
}

fn file_description(exe: &str) -> Option<String> {
    unsafe {
        let wp = wide(exe);
        let size = GetFileVersionInfoSizeW(PCWSTR(wp.as_ptr()), None);
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        GetFileVersionInfoW(PCWSTR(wp.as_ptr()), None, size, buf.as_mut_ptr() as *mut c_void).ok()?;
        let mut ptr: *mut c_void = std::ptr::null_mut();
        let mut len = 0u32;
        if !VerQueryValueW(buf.as_ptr() as *const c_void, w!("\\VarFileInfo\\Translation"), &mut ptr, &mut len)
            .as_bool()
            || len < 4
        {
            return None;
        }
        let tr = ptr as *const u16;
        let q = wide(&format!("\\StringFileInfo\\{:04x}{:04x}\\FileDescription", *tr, *tr.add(1)));
        if !VerQueryValueW(buf.as_ptr() as *const c_void, PCWSTR(q.as_ptr()), &mut ptr, &mut len).as_bool() || len == 0 {
            return None;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr as *const u16, len as usize));
        let s = s.trim_end_matches('\0').trim().to_string();
        (!s.is_empty()).then_some(s)
    }
}

/// Cible d'un raccourci .lnk (pour reconnaître l'appli épinglée quand elle tourne).
pub fn lnk_target(path: &str) -> Option<String> {
    ensure_com();
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let file: IPersistFile = link.cast().ok()?;
        let wp = wide(path);
        file.Load(PCWSTR(wp.as_ptr()), STGM_READ).ok()?;
        let mut buf = [0u16; 1024];
        link.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
        let n = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        (n > 0).then(|| String::from_utf16_lossy(&buf[..n]))
    }
}
