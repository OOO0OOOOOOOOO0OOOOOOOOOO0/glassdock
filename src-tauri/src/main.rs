#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod glass;
mod icons;
mod shell;
mod tasks;
mod win;

use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicIsize, Ordering},
        Mutex,
    },
    time::Duration,
};
use tauri::{
    menu::{Menu, MenuItem, PredefinedMenuItem},
    AppHandle, Emitter, Manager, RunEvent, State, WindowEvent,
};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};
use windows::core::{w, BOOL, PCWSTR};
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, RECT};
use windows::Win32::System::Console::SetConsoleCtrlHandler;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, SetWindowPos, ShowWindowAsync, HWND_TOPMOST, SWP_NOACTIVATE, SW_HIDE,
    SW_SHOWNOACTIVATE, SW_SHOWNORMAL,
};

/// Hauteur du dock (px logiques) et rayon des coins (aligné sur les coins DWM de Windows 11).
const DOCK_H: f64 = 58.0;
const RADIUS: f64 = 8.0;

// ---------------------------------------------------------------- Réglages

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
struct Settings {
    /// Masquer la barre des tâches Windows pendant que GlassDock tourne.
    hide_windows_taskbar: bool,
    /// Réserver le bas de l'écran : les fenêtres maximisées s'arrêtent au-dessus du dock.
    reserve_space: bool,
    /// Masquer le dock quand une appli est en plein écran (jeux, vidéos).
    hide_on_fullscreen: bool,
    /// "acrylic" | "blur" | "none"
    blur: String,
    /// Teinte du verre [r, g, b, alpha 0-255]. Alpha plus bas = plus transparent.
    tint: [u8; 4],
    /// Espace entre le dock et le bas de l'écran (px logiques).
    bottom_margin: f64,
    /// Raccourci du lanceur.
    hotkey: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            hide_windows_taskbar: true,
            reserve_space: true,
            hide_on_fullscreen: true,
            blur: "acrylic".into(),
            tint: [18, 20, 28, 120],
            bottom_margin: 8.0,
            hotkey: "Alt+Space".into(),
        }
    }
}

fn load_settings(path: &Path) -> Settings {
    match fs::read_to_string(path) {
        // Fichier présent mais invalide : on ne l'écrase pas, on utilise les valeurs par défaut.
        Ok(t) => match serde_json::from_str::<Settings>(&t) {
            Ok(s) => {
                let _ = fs::write(path, serde_json::to_string_pretty(&s).unwrap_or_default()); // ajoute les nouvelles clés
                s
            }
            Err(_) => Settings::default(),
        },
        Err(_) => {
            let s = Settings::default();
            let _ = fs::write(path, serde_json::to_string_pretty(&s).unwrap_or_default());
            s
        }
    }
}

// ---------------------------------------------------------------- Modèle

#[derive(Serialize, Deserialize, Clone)]
struct Item {
    name: String,
    path: String,
    kind: String, // app | file | folder | cmd
    /// Exécutable à utiliser pour l'icône / la détection (facultatif).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    exe: Option<String>,
}

#[derive(Serialize, Clone, PartialEq)]
struct WinEntry {
    hwnd: isize,
    title: String,
    minimized: bool,
}

#[derive(Serialize, Clone, PartialEq)]
struct DockItem {
    id: String,
    name: String,
    icon: Option<String>,
    pinned: bool,
    launch: String,
    windows: Vec<WinEntry>,
    active: bool,
}

#[derive(Default)]
struct Live {
    wins: Vec<tasks::Win>,
    last_fg: isize,
    order: Vec<String>,
    snapshot: Vec<DockItem>,
}

struct AppState {
    index: Mutex<Vec<Item>>,
    pinned: Mutex<Vec<Item>>,
    store: PathBuf,
    settings_path: PathBuf,
    settings: Settings,
    live: Mutex<Live>,
    pin_stems: Mutex<HashMap<String, String>>,
    dirty: AtomicBool,
    dock_hwnd: AtomicIsize,
    dock_width: Mutex<f64>,
}

fn default_pinned() -> Vec<Item> {
    [
        ("Explorateur", "explorer.exe"),
        ("Terminal", "wt.exe"),
        ("Bloc-notes", "notepad.exe"),
        ("Calculatrice", "calc.exe"),
        ("Paramètres", "ms-settings:"),
    ]
    .iter()
    .map(|(n, p)| Item { name: n.to_string(), path: p.to_string(), kind: "app".into(), exe: None })
    .collect()
}

fn windir() -> String {
    std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into())
}

/// Nom d'exécutable (sans extension) qui permet de relier une épingle à ses fenêtres ouvertes.
fn pinned_stem(it: &Item) -> String {
    let p = it.exe.clone().unwrap_or_else(|| it.path.clone());
    let lower = p.to_lowercase();
    if lower.starts_with("ms-settings:") {
        return "systemsettings".into();
    }
    let target = if lower.ends_with(".lnk") {
        icons::lnk_target(&p).unwrap_or(p)
    } else {
        win::resolve_path(&p).unwrap_or(p)
    };
    let s = win::stem_lower(&target);
    // Lanceurs dont le processus réel porte un autre nom.
    match s.as_str() {
        "wt" => "windowsterminal".into(),
        "calc" => "calculatorapp".into(),
        _ => s,
    }
}

fn pinned_icon_path(it: &Item) -> String {
    if let Some(e) = &it.exe {
        return e.clone();
    }
    if it.path.to_lowercase().starts_with("ms-settings:") {
        return format!(r"{}\ImmersiveControlPanel\SystemSettings.exe", windir());
    }
    it.path.clone()
}

/// Fusionne les épingles et les fenêtres ouvertes en une liste d'icônes du dock.
fn build_snapshot(s: &AppState) -> Vec<DockItem> {
    let pinned = s.pinned.lock().unwrap().clone();
    let (wins, last_fg, mut order) = {
        let l = s.live.lock().unwrap();
        (l.wins.clone(), l.last_fg, l.order.clone())
    };

    // Regroupe par exécutable, dans l'ordre Z.
    let mut groups: Vec<(String, String, Vec<&tasks::Win>)> = Vec::new();
    for w in &wins {
        let k = w.exe.to_lowercase();
        match groups.iter_mut().find(|g| g.0 == k) {
            Some(g) => g.2.push(w),
            None => groups.push((k, w.exe.clone(), vec![w])),
        }
    }
    let to_entries = |ws: &[&tasks::Win]| -> (Vec<WinEntry>, bool) {
        let active = ws.iter().any(|w| w.hwnd == last_fg && !w.minimized);
        let e = ws.iter().map(|w| WinEntry { hwnd: w.hwnd, title: w.title.clone(), minimized: w.minimized }).collect();
        (e, active)
    };

    let mut used = vec![false; groups.len()];
    let mut out = Vec::new();
    for it in &pinned {
        let stem = {
            let cached = s.pin_stems.lock().unwrap().get(&it.path).cloned();
            cached.unwrap_or_else(|| {
                let st = pinned_stem(it);
                s.pin_stems.lock().unwrap().insert(it.path.clone(), st.clone());
                st
            })
        };
        let mut ws: Vec<&tasks::Win> = Vec::new();
        for (i, g) in groups.iter().enumerate() {
            if !used[i] && win::stem_lower(&g.1) == stem {
                used[i] = true;
                ws.extend(g.2.iter().copied());
            }
        }
        let (windows, active) = to_entries(&ws);
        out.push(DockItem {
            id: format!("pin:{}", it.path),
            name: it.name.clone(),
            icon: icons::icon_for(&pinned_icon_path(it)),
            pinned: true,
            launch: it.path.clone(),
            windows,
            active,
        });
    }

    // Applis ouvertes non épinglées : ordre d'apparition stable.
    let keys: Vec<String> =
        groups.iter().enumerate().filter(|(i, _)| !used[*i]).map(|(_, g)| g.0.clone()).collect();
    order.retain(|k| keys.contains(k));
    for k in &keys {
        if !order.contains(k) {
            order.push(k.clone());
        }
    }
    for k in &order {
        let Some(g) = groups.iter().find(|g| &g.0 == k) else { continue };
        let (windows, active) = to_entries(&g.2);
        out.push(DockItem {
            id: format!("run:{}", k),
            name: icons::display_name(&g.1).unwrap_or_else(|| win::stem_lower(&g.1)),
            icon: icons::icon_for(&g.1),
            pinned: false,
            launch: g.1.clone(),
            windows,
            active,
        });
    }
    s.live.lock().unwrap().order = order;
    out
}

fn find_item(s: &AppState, id: &str) -> Option<DockItem> {
    s.live.lock().unwrap().snapshot.iter().find(|i| i.id == id).cloned()
}

fn save_pinned(s: &AppState) {
    let p = s.pinned.lock().unwrap();
    let _ = fs::write(&s.store, serde_json::to_string_pretty(&*p).unwrap_or_default());
    drop(p);
    s.dirty.store(true, Ordering::SeqCst);
}

/// Ouvre un fichier / appli / URI (ms-settings:…) comme un double-clic.
fn shell_open(file: String, params: Option<String>) {
    std::thread::spawn(move || {
        win::ensure_com();
        let f = win::wide(&file);
        let p = params.map(|p| win::wide(&p));
        unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                PCWSTR(f.as_ptr()),
                p.as_ref().map_or(PCWSTR::null(), |p| PCWSTR(p.as_ptr())),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            );
        }
    });
}

fn activate_window(s: &AppState, h: isize) {
    s.live.lock().unwrap().last_fg = h;
    s.dirty.store(true, Ordering::SeqCst);
    std::thread::spawn(move || tasks::activate(h));
}

// ---------------------------------------------------------------- Placement du dock

/// À appeler sur le thread principal.
fn layout_dock(app: &AppHandle) {
    let s = app.state::<AppState>();
    let Some(w) = app.get_webview_window("dock") else { return };
    let h = win::hwnd(s.dock_hwnd.load(Ordering::SeqCst));
    if h.is_invalid() {
        return;
    }
    let scale = w.scale_factor().unwrap_or(1.0);
    let mon: RECT = shell::primary_monitor_rect();
    let width = (*s.dock_width.lock().unwrap() * scale).round() as i32;
    let height = (DOCK_H * scale).round() as i32;
    let margin = (s.settings.bottom_margin * scale).round() as i32;
    let bottom = if s.settings.reserve_space {
        shell::register_appbar(h, mon, height + margin * 2)
    } else {
        mon.bottom
    };
    let x = mon.left + (mon.right - mon.left - width) / 2;
    let y = bottom - margin - height;
    unsafe {
        let _ = SetWindowPos(h, Some(HWND_TOPMOST), x, y, width, height, SWP_NOACTIVATE);
    }
    glass::round_corners(h, width, height, (RADIUS * scale).round() as i32);
}

// ---------------------------------------------------------------- Boucle de surveillance

fn poller(app: AppHandle) {
    win::ensure_com();
    let own = std::process::id();
    let mut tray_prev = shell::primary_tray();
    let mut mon_prev = shell::primary_monitor_rect();
    let mut fs_hidden = false;
    loop {
        let s = app.state::<AppState>();
        shell::enforce();

        // explorer.exe redémarré ou résolution changée : on se réenregistre et on se replace.
        let tray = shell::primary_tray();
        let mon = shell::primary_monitor_rect();
        if (tray != 0 && tray != tray_prev) || mon != mon_prev {
            if tray != tray_prev {
                shell::forget_appbar();
            }
            tray_prev = tray;
            mon_prev = mon;
            let a = app.clone();
            let _ = app.run_on_main_thread(move || layout_dock(&a));
        }

        let fg = unsafe { GetForegroundWindow() };
        let fg_own = win::window_pid(fg) == own;
        let wins = tasks::enumerate(own);
        {
            let mut l = s.live.lock().unwrap();
            if !fg.is_invalid() && !fg_own {
                if shell::is_desktop_window(fg) {
                    l.last_fg = 0;
                } else if wins.iter().any(|w| w.hwnd == win::hval(fg)) {
                    l.last_fg = win::hval(fg);
                }
            }
            l.wins = wins;
        }

        if s.settings.hide_on_fullscreen {
            let dock = win::hwnd(s.dock_hwnd.load(Ordering::SeqCst));
            let fs = !fg_own && shell::is_fullscreen(fg, dock);
            if fs != fs_hidden {
                fs_hidden = fs;
                unsafe {
                    let _ = ShowWindowAsync(dock, if fs { SW_HIDE } else { SW_SHOWNOACTIVATE });
                }
            }
        }

        let snap = build_snapshot(&s);
        let changed = {
            let mut l = s.live.lock().unwrap();
            if l.snapshot != snap {
                l.snapshot = snap.clone();
                true
            } else {
                false
            }
        };
        if changed {
            let _ = app.emit("dock-changed", snap);
        }

        for _ in 0..7 {
            if s.dirty.swap(false, Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

// ---------------------------------------------------------------- Commandes du dock

#[tauri::command]
fn get_dock(s: State<AppState>) -> Vec<DockItem> {
    s.live.lock().unwrap().snapshot.clone()
}

#[tauri::command]
fn get_settings(s: State<AppState>) -> Settings {
    s.settings.clone()
}

/// Clic gauche : lancer, mettre au premier plan, minimiser, ou passer à la fenêtre suivante.
#[tauri::command]
fn activate_item(s: State<AppState>, id: String) {
    let Some(it) = find_item(&s, &id) else { return };
    if it.windows.is_empty() {
        shell_open(it.launch, None);
        return;
    }
    let last = s.live.lock().unwrap().last_fg;
    let target = if it.windows.len() == 1 {
        let w = &it.windows[0];
        if w.hwnd == last && !w.minimized {
            tasks::minimize(w.hwnd);
            s.dirty.store(true, Ordering::SeqCst);
            return;
        }
        w.hwnd
    } else {
        let mut ws: Vec<isize> = it.windows.iter().map(|w| w.hwnd).collect();
        ws.sort();
        match ws.iter().position(|h| *h == last) {
            Some(i) if it.active => ws[(i + 1) % ws.len()],
            _ => it.windows[0].hwnd,
        }
    };
    activate_window(&s, target);
}

/// Clic molette : nouvelle instance.
#[tauri::command]
fn new_instance(s: State<AppState>, id: String) {
    if let Some(it) = find_item(&s, &id) {
        shell_open(it.launch, None);
    }
}

fn menu_label(t: &str) -> String {
    let t: String = if t.chars().count() > 60 { t.chars().take(57).collect::<String>() + "…" } else { t.into() };
    t.replace('&', "&&")
}

/// Clic droit sur une icône : menu natif.
#[tauri::command]
fn item_menu(app: AppHandle, s: State<AppState>, id: String) -> Result<(), String> {
    let Some(it) = find_item(&s, &id) else { return Ok(()) };
    let e = |e: tauri::Error| e.to_string();
    let menu = Menu::new(&app).map_err(e)?;
    for w in &it.windows {
        let label = menu_label(if w.title.is_empty() { &it.name } else { &w.title });
        menu.append(&MenuItem::with_id(&app, format!("act:{}", w.hwnd), label, true, None::<&str>).map_err(e)?)
            .map_err(e)?;
    }
    if !it.windows.is_empty() {
        menu.append(&PredefinedMenuItem::separator(&app).map_err(e)?).map_err(e)?;
    }
    let open = if it.windows.is_empty() { "Ouvrir" } else { "Nouvelle fenêtre" };
    menu.append(&MenuItem::with_id(&app, format!("new:{}", it.id), open, true, None::<&str>).map_err(e)?).map_err(e)?;
    let (pid, plabel) = if it.pinned {
        (format!("unpin:{}", it.launch), "Désépingler du dock")
    } else {
        (format!("pin:{}", it.id), "Épingler au dock")
    };
    menu.append(&MenuItem::with_id(&app, pid, plabel, true, None::<&str>).map_err(e)?).map_err(e)?;
    match it.windows.len() {
        0 => {}
        1 => menu
            .append(
                &MenuItem::with_id(&app, format!("close:{}", it.windows[0].hwnd), "Fermer la fenêtre", true, None::<&str>)
                    .map_err(e)?,
            )
            .map_err(e)?,
        _ => menu
            .append(
                &MenuItem::with_id(&app, format!("closeall:{}", it.id), "Fermer toutes les fenêtres", true, None::<&str>)
                    .map_err(e)?,
            )
            .map_err(e)?,
    }
    if let Some(d) = app.get_webview_window("dock") {
        d.popup_menu(&menu).map_err(e)?;
    }
    Ok(())
}

fn glassdock_menu(app: &AppHandle) -> tauri::Result<()> {
    let menu = Menu::new(app)?;
    let tb = if shell::is_taskbar_hidden() { "Afficher la barre des tâches Windows" } else { "Masquer la barre des tâches Windows" };
    menu.append(&MenuItem::with_id(app, "gd:launcher", "Lanceur (Alt+Espace)", true, None::<&str>)?)?;
    menu.append(&MenuItem::with_id(app, "gd:taskmgr", "Gestionnaire des tâches", true, None::<&str>)?)?;
    menu.append(&MenuItem::with_id(app, "gd:taskbar", tb, true, None::<&str>)?)?;
    menu.append(&MenuItem::with_id(app, "gd:settings", "Réglages de GlassDock…", true, None::<&str>)?)?;
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    menu.append(&MenuItem::with_id(app, "gd:quit", "Quitter GlassDock", true, None::<&str>)?)?;
    if let Some(d) = app.get_webview_window("dock") {
        d.popup_menu(&menu)?;
    }
    Ok(())
}

fn on_menu(app: &AppHandle, id: &str) {
    let s = app.state::<AppState>();
    let Some((kind, arg)) = id.split_once(':') else { return };
    match kind {
        "act" => {
            if let Ok(h) = arg.parse() {
                activate_window(&s, h);
            }
        }
        "close" => {
            if let Ok(h) = arg.parse() {
                tasks::close(h);
            }
        }
        "closeall" => {
            if let Some(it) = find_item(&s, arg) {
                it.windows.iter().for_each(|w| tasks::close(w.hwnd));
            }
        }
        "new" => {
            if let Some(it) = find_item(&s, arg) {
                shell_open(it.launch, None);
            }
        }
        "pin" => {
            if let Some(it) = find_item(&s, arg) {
                do_pin(&s, Item { name: it.name, path: it.launch, kind: "app".into(), exe: None });
            }
        }
        "unpin" => do_unpin(&s, arg),
        "gd" => match arg {
            "launcher" => toggle_launcher(app),
            "taskmgr" => shell_open("taskmgr.exe".into(), None),
            "settings" => {
                shell_open("notepad.exe".into(), Some(format!("\"{}\"", s.settings_path.display())));
            }
            "taskbar" => {
                if shell::is_taskbar_hidden() {
                    shell::restore_taskbar();
                } else {
                    shell::hide_taskbar();
                }
                layout_dock(app);
            }
            "quit" => app.exit(0),
            _ => {}
        },
        _ => {}
    }
}

/// Boutons système du dock.
#[tauri::command]
fn shell_action(app: AppHandle, action: String) -> Result<(), String> {
    match action.as_str() {
        "start" => shell::send_combo(&[shell::VK_LWIN]),
        "quick" => shell::send_combo(&[shell::VK_LWIN, b'A' as u16]),
        "notif" => shell::send_combo(&[shell::VK_LWIN, b'N' as u16]),
        "desktop" => shell::send_combo(&[shell::VK_LWIN, b'D' as u16]),
        "launcher" => toggle_launcher(&app),
        "menu" => glassdock_menu(&app).map_err(|e| e.to_string())?,
        _ => {}
    }
    Ok(())
}

/// Le dock mesure son contenu et demande la largeur exacte.
#[tauri::command]
fn set_dock_width(app: AppHandle, s: State<AppState>, width: f64) {
    let w = width.clamp(120.0, 4000.0);
    let mut cur = s.dock_width.lock().unwrap();
    if (*cur - w).abs() < 0.5 {
        return;
    }
    *cur = w;
    drop(cur);
    layout_dock(&app);
}

fn do_pin(s: &AppState, item: Item) {
    {
        let mut p = s.pinned.lock().unwrap();
        if p.iter().any(|i| i.path.eq_ignore_ascii_case(&item.path)) {
            return;
        }
        p.push(item);
    }
    save_pinned(s);
}

fn do_unpin(s: &AppState, path: &str) {
    s.pinned.lock().unwrap().retain(|i| i.path != path);
    save_pinned(s);
}

#[tauri::command]
fn pin(s: State<AppState>, item: Item) {
    do_pin(&s, item);
}

#[tauri::command]
fn unpin(s: State<AppState>, path: String) {
    do_unpin(&s, &path);
}

#[tauri::command]
fn reorder_pinned(s: State<AppState>, from: usize, to: usize) {
    {
        let mut p = s.pinned.lock().unwrap();
        if from >= p.len() || to >= p.len() || from == to {
            return;
        }
        let it = p.remove(from);
        p.insert(to, it);
    }
    save_pinned(&s);
}

#[tauri::command]
async fn get_icon(path: String) -> Option<String> {
    tauri::async_runtime::spawn_blocking(move || icons::icon_for(&path)).await.ok().flatten()
}

// ---------------------------------------------------------------- Lanceur

fn item(name: String, p: &Path, kind: &str) -> Item {
    Item { name, path: p.to_string_lossy().to_string(), kind: kind.into(), exe: None }
}

fn walk(dir: &Path, depth: u8, apps: bool, out: &mut Vec<Item>) {
    if depth == 0 || out.len() > 60_000 {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name == "node_modules" || name == "target" {
            continue;
        }
        if p.is_dir() {
            walk(&p, depth - 1, apps, out);
            if !apps {
                out.push(item(name, &p, "folder"));
            }
        } else if apps {
            if p.extension().map_or(false, |x| x.eq_ignore_ascii_case("lnk")) {
                let stem = p.file_stem().unwrap_or_default().to_string_lossy().to_string();
                out.push(item(stem, &p, "app"));
            }
        } else {
            out.push(item(name, &p, "file"));
        }
    }
}

fn build_index() -> Vec<Item> {
    let mut v = Vec::new();
    for var in ["ProgramData", "APPDATA"] {
        if let Ok(b) = std::env::var(var) {
            walk(&Path::new(&b).join(r"Microsoft\Windows\Start Menu\Programs"), 4, true, &mut v);
        }
    }
    if let Ok(h) = std::env::var("USERPROFILE") {
        for d in ["Desktop", "Documents", "Downloads"] {
            walk(&Path::new(&h).join(d), 4, false, &mut v);
        }
    }
    if let Ok(od) = std::env::var("OneDrive") {
        walk(Path::new(&od), 3, false, &mut v);
    }
    v
}

fn score(name: &str, q: &str) -> Option<i32> {
    if name == q {
        return Some(100);
    }
    if name.starts_with(q) {
        return Some(80);
    }
    if name.contains(q) {
        return Some(60);
    }
    let mut it = name.chars();
    for c in q.chars() {
        if !it.any(|n| n == c) {
            return None;
        }
    }
    Some(20)
}

#[tauri::command]
fn search(q: String, s: State<AppState>) -> Vec<Item> {
    let q = q.trim().to_lowercase();
    if q.is_empty() {
        return vec![];
    }
    if q == ":quit" {
        return vec![Item { name: "Quitter GlassDock".into(), path: ":quit".into(), kind: "cmd".into(), exe: None }];
    }
    let idx = s.index.lock().unwrap();
    let mut hits: Vec<(i32, &Item)> = idx
        .iter()
        .filter_map(|it| score(&it.name.to_lowercase(), &q).map(|sc| (sc + if it.kind == "app" { 5 } else { 0 }, it)))
        .collect();
    hits.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.name.len().cmp(&b.1.name.len())));
    hits.into_iter().take(8).map(|(_, i)| i.clone()).collect()
}

#[tauri::command]
fn launch(app: AppHandle, path: String) {
    if path == ":quit" {
        app.exit(0);
        return;
    }
    shell_open(path, None);
    hide_launcher(app);
}

#[tauri::command]
fn hide_launcher(app: AppHandle) {
    if let Some(w) = app.get_webview_window("launcher") {
        let _ = w.hide();
    }
}

fn toggle_launcher(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("launcher") {
        if w.is_visible().unwrap_or(false) {
            let _ = w.hide();
        } else {
            let _ = w.center();
            let _ = w.show();
            let _ = w.set_focus();
        }
    }
}

// ---------------------------------------------------------------- Démarrage / arrêt

unsafe extern "system" fn on_console_event(_: u32) -> BOOL {
    shell::cleanup();
    BOOL(0)
}

fn main() {
    // Secours : `glassdock.exe --restore-taskbar` réaffiche la barre Windows (après un plantage).
    if std::env::args().any(|a| a == "--restore-taskbar") {
        shell::cleanup();
        return;
    }

    // Une seule instance.
    unsafe {
        let _mutex = CreateMutexW(None, true, w!("Local\\GlassDockSingleInstance"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }
        std::mem::forget(_mutex);
    }

    // Toujours rendre la barre Windows, même en cas de Ctrl+C ou de panique.
    unsafe {
        let _ = SetConsoleCtrlHandler(Some(on_console_event), true);
    }
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        shell::cleanup();
        default_hook(info);
    }));

    let app = tauri::Builder::default()
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _sc, ev| {
                    if ev.state() == ShortcutState::Pressed {
                        toggle_launcher(app);
                    }
                })
                .build(),
        )
        .on_menu_event(|app, ev| on_menu(app, ev.id().as_ref()))
        .setup(|app| {
            let dir = app.path().app_config_dir()?;
            fs::create_dir_all(&dir)?;
            let settings_path = dir.join("settings.json");
            let settings = load_settings(&settings_path);
            let store = dir.join("pinned.json");
            let pinned: Vec<Item> = fs::read_to_string(&store)
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or_else(default_pinned);
            let est_width = (pinned.len() as f64 + 4.0) * 50.0 + 120.0;

            let dock = app.get_webview_window("dock").expect("fenêtre dock");
            let dock_hwnd = win::hval(win::hwnd(dock.hwnd()?.0 as isize));

            app.manage(AppState {
                index: Mutex::new(vec![]),
                pinned: Mutex::new(pinned),
                store,
                settings_path,
                settings: settings.clone(),
                live: Mutex::new(Live::default()),
                pin_stems: Mutex::new(HashMap::new()),
                dirty: AtomicBool::new(true),
                dock_hwnd: AtomicIsize::new(dock_hwnd),
                dock_width: Mutex::new(est_width),
            });

            if settings.hide_windows_taskbar {
                shell::hide_taskbar();
            }

            // Verre + coins arrondis sur les deux fenêtres.
            glass::apply_blur(win::hwnd(dock_hwnd), &settings.blur, settings.tint);
            layout_dock(app.handle());
            // show() de Tauri (et pas ShowWindow) : rend aussi le WebView2 visible.
            let _ = dock.show();

            if let Some(l) = app.get_webview_window("launcher") {
                let lh = win::hwnd(l.hwnd()?.0 as isize);
                glass::apply_blur(lh, &settings.blur, settings.tint);
                let sz = l.outer_size()?;
                let r = (RADIUS * l.scale_factor().unwrap_or(1.0)).round() as i32;
                glass::round_corners(lh, sz.width as i32, sz.height as i32, r);
                let l2 = l.clone();
                l.on_window_event(move |e| {
                    if let WindowEvent::Focused(false) = e {
                        let _ = l2.hide();
                    }
                });
            }

            let h = app.handle().clone();
            std::thread::spawn(move || {
                let v = build_index();
                *h.state::<AppState>().index.lock().unwrap() = v;
            });
            let h = app.handle().clone();
            std::thread::spawn(move || poller(h));

            if let Err(e) = app.global_shortcut().register(settings.hotkey.as_str()) {
                eprintln!("Raccourci {} indisponible : {e}", settings.hotkey);
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_dock,
            get_settings,
            activate_item,
            new_instance,
            item_menu,
            shell_action,
            set_dock_width,
            pin,
            unpin,
            reorder_pinned,
            get_icon,
            search,
            launch,
            hide_launcher
        ])
        .build(tauri::generate_context!())
        .expect("erreur au lancement de GlassDock");

    app.run(|_app, ev| {
        if let RunEvent::Exit = ev {
            shell::cleanup();
        }
    });
}
