#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod capture;
mod genie;
mod glass;
mod icons;
mod macicons;
mod places;
mod shell;
mod tasks;
mod win;

use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicIsize, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{
    menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu},
    AppHandle, Emitter, Manager, RunEvent, State, WindowEvent,
};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};
use windows::core::{w, BOOL, PCWSTR};
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, RECT};
use windows::Win32::System::Console::SetConsoleCtrlHandler;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowLongPtrW, GetWindowRect, SetWindowLongPtrW, SetWindowPos, ShowWindowAsync,
    GWL_EXSTYLE, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE, SW_SHOWNORMAL, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW,
};

/// Rayon des coins du lanceur (aligné sur les coins DWM de Windows 11).
const RADIUS: f64 = 8.0;
/// Largeur max des captures de fenêtres (vignettes + génie).
const CAPTURE_W: usize = 720;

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
    /// Taille des icônes du dock (px logiques).
    icon_size: f64,
    /// Rayon des coins du dock (px logiques).
    corner_radius: f64,
    /// Clé API macosicons.com (gratuite, personnelle : https://macosicons.com/developers). Vide = icônes Windows.
    macosicons_api_key: String,
    /// Nombre max de requêtes macOSicons par mois (le forfait gratuit en donne 50).
    macosicons_monthly_limit: u32,
    /// Recherche macOSicons à utiliser pour un exécutable, ex. {"code": "Visual Studio Code"}.
    icon_queries: HashMap<String, String>,
    /// Animation génie à la réduction / restauration des fenêtres.
    genie: bool,
    /// Durée de l'animation génie (ms).
    genie_ms: u32,
    /// Fenêtres réduites en vignettes à droite du dock (comme macOS).
    show_minimized: bool,
    show_trash: bool,
    show_clock: bool,
    /// Grossissement des icônes sous la souris, comme sur macOS.
    magnification: bool,
    /// Taille max d'une icône grossie (multiple de icon_size).
    magnify_scale: f64,
    /// "auto" (suit Windows), "light", "dark" ou "custom" (utilise `tint`).
    theme: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            hide_windows_taskbar: true,
            reserve_space: true,
            hide_on_fullscreen: true,
            blur: "acrylic".into(),
            tint: [28, 30, 38, 110],
            bottom_margin: 6.0,
            hotkey: "Alt+Space".into(),
            icon_size: 52.0,
            corner_radius: 18.0,
            macosicons_api_key: String::new(),
            macosicons_monthly_limit: 50,
            icon_queries: HashMap::new(),
            genie: true,
            genie_ms: 560,
            show_minimized: true,
            show_trash: true,
            show_clock: true,
            magnification: true,
            magnify_scale: 1.75,
            theme: "auto".into(),
        }
    }
}

/// Réglages envoyés à l'interface (sans la clé API).
#[derive(Serialize, Clone)]
struct UiSettings {
    blur: String,
    tint: [u8; 4],
    icon_size: f64,
    corner_radius: f64,
    genie: bool,
    genie_ms: u32,
    show_minimized: bool,
    show_trash: bool,
    show_clock: bool,
    magnification: bool,
    magnify_scale: f64,
    /// Thème résolu : "light" ou "dark".
    theme: String,
    headroom: f64,
}

impl Settings {
    /// Hauteur de la barre (verre) : marges + icône + points des applis ouvertes.
    fn dock_height(&self) -> f64 {
        self.icon_size + 22.0
    }
    /// Espace transparent au-dessus de la barre : icônes grossies, rebond, étiquette.
    fn headroom(&self) -> f64 {
        let grow = if self.magnification { self.icon_size * (self.magnify_scale.clamp(1.0, 3.0) - 1.0) } else { 12.0 };
        grow + 44.0
    }
    /// Thème et teinte du verre effectifs.
    fn look(&self) -> (String, [u8; 4]) {
        let light = match self.theme.as_str() {
            "light" => true,
            "dark" => false,
            "custom" => return ("dark".into(), self.tint),
            _ => shell::system_light_theme(),
        };
        if light {
            ("light".into(), [242, 242, 247, 70])
        } else {
            ("dark".into(), [36, 36, 42, 96])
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

#[derive(Serialize, Clone, PartialEq, Default)]
struct Icon {
    url: Option<String>,
    /// Icône déjà au format macOS (carré arrondi) : pas de plaque de fond.
    mac: bool,
    /// Attribution macOSicons (créateur de l'icône).
    credit: Option<String>,
}

#[derive(Serialize, Clone, PartialEq)]
struct DockItem {
    id: String,
    name: String,
    icon: Icon,
    pinned: bool,
    launch: String,
    windows: Vec<WinEntry>,
    active: bool,
}

/// Fenêtre réduite, affichée en vignette à droite du dock.
#[derive(Serialize, Clone, PartialEq)]
struct MinItem {
    hwnd: isize,
    title: String,
    app: String,
    icon: Icon,
    thumb: Option<String>,
}

#[derive(Serialize, Clone, PartialEq)]
struct TrashItem {
    full: bool,
    icon: Icon,
}

/// Dossier du dock (Téléchargements, dossiers perso) : clic = éléments récents.
#[derive(Serialize, Clone, PartialEq)]
struct FolderItem {
    id: String,
    name: String,
    icon: Icon,
}

#[derive(Serialize, Clone, PartialEq, Default)]
struct DockState {
    apps: Vec<DockItem>,
    folders: Vec<FolderItem>,
    minimized: Vec<MinItem>,
    trash: Option<TrashItem>,
    launchpad: Icon,
}

/// Géométrie courante, en pixels physiques écran.
#[derive(Default, Clone, Copy)]
struct Geo {
    scale: f64,
    content: RECT,
    bar_y: i32,
    bar_h: i32,
    bar: RECT,
}

#[derive(Default)]
struct Live {
    wins: Vec<tasks::Win>,
    last_fg: isize,
    order: Vec<String>,
    /// Ordre de réduction des fenêtres (la plus récente à droite).
    min_order: Vec<isize>,
    trash_full: bool,
    snapshot: DockState,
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
    fx_hwnd: AtomicIsize,
    /// Fenêtre « verre » (flou) sous la barre ; les icônes sont dans la fenêtre dock, transparente.
    bar_hwnd: AtomicIsize,
    /// Position de la barre dans la fenêtre dock (x, largeur) en px logiques, envoyée par l'interface.
    bar_css: Mutex<(f64, f64)>,
    geo: Mutex<Geo>,
    /// Dossier d'icônes personnelles : <nom de l'exe>.png (prioritaire sur tout le reste).
    icons_dir: PathBuf,
    /// Dossiers affichés à droite du dock (« downloads » ou chemins), dans folders.json.
    folders: Mutex<Vec<String>>,
    folders_store: PathBuf,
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

/// Première ouverture : on reprend les applis épinglées à la barre des tâches Windows,
/// avec l'Explorateur toujours en premier (comme le Finder sur macOS).
fn first_run_pins() -> Vec<Item> {
    let mut out: Vec<Item> = Vec::new();
    let mut stems: Vec<String> = Vec::new();
    for p in places::taskbar_pins() {
        let ps = p.to_string_lossy().to_string();
        // Raccourci sans fichier cible (ex. « Explorateur de fichiers », applis du Store) : la cible
        // ne permettrait pas de retrouver les fenêtres ; l'Explorateur est de toute façon ajouté plus bas.
        let target = icons::lnk_target(&ps).filter(|t| Path::new(t).is_file());
        if target.is_none() {
            continue;
        }
        let it = Item {
            name: p.file_stem().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
            path: p.to_string_lossy().to_string(),
            kind: "app".into(),
            exe: None,
        };
        let st = pinned_stem(&it);
        if !st.is_empty() && !stems.contains(&st) {
            stems.push(st);
            out.push(it);
        }
    }
    if out.is_empty() {
        return default_pinned();
    }
    match stems.iter().position(|s| s == "explorer") {
        Some(0) => {}
        Some(i) => {
            let e = out.remove(i);
            out.insert(0, e);
        }
        None => out.insert(0, default_pinned().remove(0)),
    }
    out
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

/// Nom d'appli à chercher sur macOSicons pour les exécutables Windows courants.
fn mac_alias(stem: &str) -> Option<&'static str> {
    Some(match stem {
        "explorer" => "Finder",
        "windowsterminal" | "wt" | "cmd" | "powershell" | "pwsh" | "conhost" => "Terminal",
        "notepad" => "TextEdit",
        "calculatorapp" | "calc" => "Calculator",
        "systemsettings" => "System Settings",
        "msedge" => "Microsoft Edge",
        "chrome" => "Google Chrome",
        "firefox" => "Firefox",
        "brave" => "Brave Browser",
        "opera" => "Opera",
        "code" => "Visual Studio Code",
        "cursor" => "Cursor",
        "spotify" => "Spotify",
        "telegram" => "Telegram",
        "discord" => "Discord",
        "whatsapp" => "WhatsApp",
        "claude" => "Claude",
        "chatgpt" => "ChatGPT",
        "slack" => "Slack",
        "ms-teams" | "teams" => "Microsoft Teams",
        "outlook" | "olk" => "Microsoft Outlook",
        "winword" => "Microsoft Word",
        "excel" => "Microsoft Excel",
        "powerpnt" => "Microsoft PowerPoint",
        "onenote" => "Microsoft OneNote",
        "vlc" => "VLC",
        "steam" => "Steam",
        "obs64" => "OBS",
        "notion" => "Notion",
        "obsidian" => "Obsidian",
        "figma" => "Figma",
        "zoom" => "Zoom",
        "taskmgr" => "Activity Monitor",
        "mspaint" => "Preview",
        "photos" => "Photos",
        "winstore.app" => "App Store",
        "thunderbird" => "Thunderbird",
        "signal" => "Signal",
        "1password" => "1Password",
        "bitwarden" => "Bitwarden",
        "githubdesktop" => "GitHub Desktop",
        "postman" => "Postman",
        "blender" => "Blender",
        "audacity" => "Audacity",
        "idea64" => "IntelliJ IDEA",
        "pycharm64" => "PyCharm",
        "__launchpad" => "Launchpad",
        "__trash" => "Trash",
        "__trash_full" => "Trash Full",
        _ => return None,
    })
}

/// Icône d'une appli : dossier perso > macOSicons > icône Windows.
fn resolve_icon(s: &AppState, stem: &str, query: Option<String>, fallback: impl FnOnce() -> Option<String>) -> Icon {
    let own = s.icons_dir.join(format!("{}.png", stem.trim_start_matches("__")));
    if own.is_file() {
        if let Some(url) = icons::file_icon_url(&own) {
            return Icon { url: Some(url), mac: true, credit: None };
        }
    }
    if macicons::enabled() {
        let q = s.settings.icon_queries.get(stem).cloned().or_else(|| mac_alias(stem).map(String::from)).or(query);
        if let Some(m) = q.and_then(|q| macicons::lookup(&q)) {
            if let Some(url) = m.file.as_deref().and_then(|f| icons::file_icon_url(Path::new(f))) {
                let who = if m.credit.is_empty() { String::new() } else { format!("{} · ", m.credit) };
                return Icon { url: Some(url), mac: true, credit: Some(format!("Icône « {} » : {who}macOSicons.com", m.app_name)) };
            }
        }
    }
    Icon { url: fallback(), mac: false, credit: None }
}

fn pin_query(it: &Item) -> Option<String> {
    if it.path.to_lowercase().ends_with(".lnk") {
        return Some(it.name.clone());
    }
    let p = win::resolve_path(&it.path).unwrap_or_else(|| it.path.clone());
    icons::display_name(&p).or_else(|| Some(it.name.clone()))
}

/// Fusionne les épingles, les fenêtres ouvertes, les fenêtres réduites et la corbeille.
fn build_snapshot(s: &AppState) -> DockState {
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
        let icon = resolve_icon(s, &stem, pin_query(it), || icons::system_icon_url(&pinned_icon_path(it)));
        out.push(DockItem {
            id: format!("pin:{}", it.path),
            name: it.name.clone(),
            icon,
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
        let name = icons::display_name(&g.1).unwrap_or_else(|| win::stem_lower(&g.1));
        let icon = resolve_icon(s, &win::stem_lower(&g.1), Some(name.clone()), || icons::system_icon_url(&g.1));
        out.push(DockItem {
            id: format!("run:{}", k),
            name,
            icon,
            pinned: false,
            launch: g.1.clone(),
            windows,
            active,
        });
    }
    s.live.lock().unwrap().order = order;

    // Fenêtres réduites, dans l'ordre où elles ont été réduites.
    let mut minimized = Vec::new();
    if s.settings.show_minimized {
        let min_order = {
            let mut l = s.live.lock().unwrap();
            let now_min: Vec<isize> = wins.iter().filter(|w| w.minimized).map(|w| w.hwnd).collect();
            l.min_order.retain(|h| now_min.contains(h));
            for h in now_min {
                if !l.min_order.contains(&h) {
                    l.min_order.push(h);
                }
            }
            l.min_order.clone()
        };
        for h in min_order {
            let Some(w) = wins.iter().find(|w| w.hwnd == h) else { continue };
            let Some(app) = out.iter().find(|a| a.windows.iter().any(|x| x.hwnd == h)) else { continue };
            minimized.push(MinItem {
                hwnd: h,
                title: w.title.clone(),
                app: app.id.clone(),
                icon: app.icon.clone(),
                thumb: capture::info(h).map(|c| c.0),
            });
        }
    }

    let trash = s.settings.show_trash.then(|| {
        let full = s.live.lock().unwrap().trash_full;
        let (stem, stock) = if full { ("__trash_full", 32) } else { ("__trash", 31) };
        TrashItem { full, icon: resolve_icon(s, stem, None, || icons::stock_icon_url(stock)) }
    });
    let launchpad = resolve_icon(s, "__launchpad", None, || None);
    let folders = s
        .folders
        .lock()
        .unwrap()
        .clone()
        .into_iter()
        .filter_map(|spec| {
            let path = places::resolve_folder(&spec)?;
            let name = if spec.eq_ignore_ascii_case("downloads") {
                "Téléchargements".to_string()
            } else {
                path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| spec.clone())
            };
            let key = if spec.eq_ignore_ascii_case("downloads") { "__downloads".to_string() } else { format!("__folder_{}", win::stem_lower(&path.to_string_lossy())) };
            let p = path.to_string_lossy().to_string();
            let icon = resolve_icon(s, &key, None, || icons::system_icon_url(&p));
            Some(FolderItem { id: spec, name, icon })
        })
        .collect();
    DockState { apps: out, folders, minimized, trash, launchpad }
}

fn find_item(s: &AppState, id: &str) -> Option<DockItem> {
    s.live.lock().unwrap().snapshot.apps.iter().find(|i| i.id == id).cloned()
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

/// Rectangle relatif à la fenêtre fx (pixels physiques) : c'est le repère où le génie est dessiné.
fn rel(r: RECT) -> [i32; 4] {
    let mut o = shell::primary_monitor_rect();
    if let Some(s) = APP.get().map(|a| a.state::<AppState>()) {
        let fx = win::hwnd(s.fx_hwnd.load(Ordering::SeqCst));
        if !fx.is_invalid() {
            unsafe {
                let _ = GetWindowRect(fx, &mut o);
            }
        }
    }
    [r.left - o.left, r.top - o.top, r.right - o.left, r.bottom - o.top]
}

static APP: std::sync::OnceLock<AppHandle> = std::sync::OnceLock::new();

fn dock_rect(s: &AppState) -> [i32; 4] {
    let mut r = RECT::default();
    unsafe {
        let _ = GetWindowRect(win::hwnd(s.dock_hwnd.load(Ordering::SeqCst)), &mut r);
    }
    rel(r)
}

/// La fenêtre fx (animation génie) couvre l'écran principal, au-dessus du dock, sans jamais
/// prendre le focus ni les clics.
fn layout_fx(s: &AppState) {
    let h = win::hwnd(s.fx_hwnd.load(Ordering::SeqCst));
    if h.is_invalid() {
        return;
    }
    let m = shell::primary_monitor_rect();
    unsafe {
        let _ = SetWindowPos(h, Some(HWND_TOPMOST), m.left, m.top, m.right - m.left, m.bottom - m.top, SWP_NOACTIVATE);
    }
}

/// À appeler sur le thread principal.
/// Place les fenêtres : dock (icônes, toute la largeur de l'écran, transparente) au-dessus de la
/// fenêtre « verre » (flou, juste la barre). À appeler sur le thread principal.
fn layout_dock(app: &AppHandle) {
    let s = app.state::<AppState>();
    let Some(w) = app.get_webview_window("dock") else { return };
    let h = win::hwnd(s.dock_hwnd.load(Ordering::SeqCst));
    if h.is_invalid() {
        return;
    }
    let scale = w.scale_factor().unwrap_or(1.0);
    let mon: RECT = shell::primary_monitor_rect();
    let bar_h = (s.settings.dock_height() * scale).round() as i32;
    let head = (s.settings.headroom() * scale).round() as i32;
    let margin = (s.settings.bottom_margin * scale).round() as i32;
    let bottom = if s.settings.reserve_space {
        shell::register_appbar(h, mon, bar_h + margin * 2)
    } else {
        mon.bottom
    };
    let bar_y = bottom - margin - bar_h;
    let content = RECT { left: mon.left, top: bar_y - head, right: mon.right, bottom: bar_y + bar_h };
    {
        let mut g = s.geo.lock().unwrap();
        g.scale = scale;
        g.content = content;
        g.bar_y = bar_y;
        g.bar_h = bar_h;
    }
    place_bar(&s, true);
    unsafe {
        let _ = SetWindowPos(
            h,
            Some(HWND_TOPMOST),
            content.left,
            content.top,
            content.right - content.left,
            content.bottom - content.top,
            SWP_NOACTIVATE,
        );
    }
    layout_fx(&s);
}

/// Replace la fenêtre « verre » sous la barre (appelé à chaque image pendant le grossissement).
fn place_bar(s: &AppState, zorder: bool) {
    let bh = win::hwnd(s.bar_hwnd.load(Ordering::SeqCst));
    let (x, w) = *s.bar_css.lock().unwrap();
    let mut g = s.geo.lock().unwrap();
    if g.scale == 0.0 {
        return;
    }
    let r = RECT {
        left: g.content.left + (x * g.scale).round() as i32,
        top: g.bar_y,
        right: g.content.left + ((x + w) * g.scale).round() as i32,
        bottom: g.bar_y + g.bar_h,
    };
    g.bar = r;
    let scale = g.scale;
    drop(g);
    if bh.is_invalid() {
        return;
    }
    let flags = if zorder { SWP_NOACTIVATE } else { SWP_NOACTIVATE | SWP_NOZORDER };
    unsafe {
        let _ = SetWindowPos(bh, Some(HWND_TOPMOST), r.left, r.top, r.right - r.left, r.bottom - r.top, flags);
    }
    glass::round_region(bh, r.right - r.left, r.bottom - r.top, (s.settings.corner_radius * scale).round() as i32);
}

/// Les zones transparentes du dock laissent passer les clics : la fenêtre ne devient « cliquable »
/// que quand la souris est sur la barre (puis sur les icônes grossies, tant qu'elle reste dessus).
fn hover_watch(app: AppHandle) {
    use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, WS_EX_TRANSPARENT};
    let mut hot = false;
    loop {
        std::thread::sleep(Duration::from_millis(12));
        let s = app.state::<AppState>();
        let h = win::hwnd(s.dock_hwnd.load(Ordering::SeqCst));
        let g = *s.geo.lock().unwrap();
        let mut pt = windows::Win32::Foundation::POINT::default();
        if h.is_invalid() || g.scale == 0.0 || unsafe { GetCursorPos(&mut pt) }.is_err() {
            continue;
        }
        let pad = (s.settings.icon_size * g.scale) as i32;
        let in_bar = pt.x >= g.bar.left && pt.x < g.bar.right && pt.y >= g.bar.top - 2 && pt.y <= g.content.bottom + 8;
        let in_zone = pt.x >= g.bar.left - pad && pt.x < g.bar.right + pad && pt.y >= g.content.top && pt.y <= g.content.bottom + 8;
        let now = if hot { in_zone } else { in_bar };
        // On réaffirme le style à chaque tour : Tao peut le recalculer.
        unsafe {
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
            let want = if now { ex & !(WS_EX_TRANSPARENT.0 as isize) } else { ex | WS_EX_TRANSPARENT.0 as isize };
            if want != ex {
                SetWindowLongPtrW(h, GWL_EXSTYLE, want);
            }
        }
        if now != hot {
            hot = now;
            let _ = app.emit_to("dock", "dock-hover", hot);
        }
    }
}

// ---------------------------------------------------------------- Boucle de surveillance

fn poller(app: AppHandle) {
    win::ensure_com();
    let own = std::process::id();
    let mut tray_prev = shell::primary_tray();
    let mut mon_prev = shell::primary_monitor_rect();
    let mut fs_hidden = false;
    let mut last_cap = Instant::now() - Duration::from_secs(10);
    let mut last_cap_h = 0isize;
    let mut pending: Vec<(isize, Instant)> = Vec::new();
    let mut tick: u32 = 0;
    loop {
        tick = tick.wrapping_add(1);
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

        // Capture régulière de la fenêtre active : sert de vignette et d'image pour le génie
        // (une fois réduite, une fenêtre ne peut plus être capturée).
        let want_caps = s.settings.genie || s.settings.show_minimized;
        let fgv = win::hval(fg);
        if want_caps
            && !fg_own
            && wins.iter().any(|w| w.hwnd == fgv && !w.minimized)
            && (fgv != last_cap_h || last_cap.elapsed() > Duration::from_millis(1500))
        {
            capture::capture(fgv, CAPTURE_W);
            last_cap = Instant::now();
            last_cap_h = fgv;
        }
        if tick % 20 == 0 {
            capture::retain(&wins.iter().map(|w| w.hwnd).collect::<Vec<_>>());
        }
        if s.settings.show_trash && tick % 8 == 1 {
            let full = shell::recycle_bin_count() > 0;
            s.live.lock().unwrap().trash_full = full;
        }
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
                let fx = win::hwnd(s.fx_hwnd.load(Ordering::SeqCst));
                let bar = win::hwnd(s.bar_hwnd.load(Ordering::SeqCst));
                unsafe {
                    let _ = ShowWindowAsync(dock, if fs { SW_HIDE } else { SW_SHOWNOACTIVATE });
                    if !bar.is_invalid() {
                        let _ = ShowWindowAsync(bar, if fs { SW_HIDE } else { SW_SHOWNOACTIVATE });
                    }
                    if !fx.is_invalid() {
                        let _ = ShowWindowAsync(fx, if fs { SW_HIDE } else { SW_SHOWNOACTIVATE });
                    }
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

        // Génie : une fenêtre vient d'être réduite. On attend qu'elle apparaisse réduite dans
        // l'instantané (le dock a alors sa vignette), puis le dock lance l'animation.
        pending.extend(genie::take_pending().into_iter().map(|h| (h, Instant::now())));
        if !pending.is_empty() {
            let mins: Vec<isize> = s.live.lock().unwrap().wins.iter().filter(|w| w.minimized).map(|w| w.hwnd).collect();
            let dock = dock_rect(&s);
            pending.retain(|(h, t)| {
                if mins.contains(h) {
                    if s.settings.genie {
                        if let Some((img, r)) = capture::info(*h) {
                            let _ = app.emit_to(
                                "dock",
                                "genie",
                                serde_json::json!({ "hwnd": h, "img": img, "from": rel(r), "dock": dock }),
                            );
                        }
                    }
                    return false;
                }
                t.elapsed() < Duration::from_secs(1)
            });
        }

        for _ in 0..7 {
            if s.dirty.swap(false, Ordering::SeqCst) | genie::WAKE.swap(false, Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

// ---------------------------------------------------------------- Commandes du dock

#[tauri::command]
fn get_dock(s: State<AppState>) -> DockState {
    s.live.lock().unwrap().snapshot.clone()
}

#[tauri::command]
fn get_settings(s: State<AppState>) -> UiSettings {
    let st = &s.settings;
    UiSettings {
        blur: st.blur.clone(),
        tint: st.look().1,
        magnification: st.magnification,
        magnify_scale: st.magnify_scale.clamp(1.0, 3.0),
        theme: st.look().0,
        headroom: st.headroom(),
        icon_size: st.icon_size,
        corner_radius: st.corner_radius,
        genie: st.genie,
        genie_ms: st.genie_ms,
        show_minimized: st.show_minimized,
        show_trash: st.show_trash,
        show_clock: st.show_clock,
    }
}

/// Clic gauche : lancer, mettre au premier plan, réduire, ou passer à la fenêtre suivante.
/// Renvoie une fenêtre réduite à restaurer avec l'effet génie (c'est le dock qui l'anime).
#[tauri::command]
fn activate_item(s: State<AppState>, id: String) -> Option<isize> {
    let it = find_item(&s, &id)?;
    if it.windows.is_empty() {
        shell_open(it.launch, None);
        return None;
    }
    let last = s.live.lock().unwrap().last_fg;
    let visible: Vec<isize> = it.windows.iter().filter(|w| !w.minimized).map(|w| w.hwnd).collect();
    if !it.active && visible.len() > 1 {
        // Comme macOS : toutes les fenêtres de l'appli passent devant, la plus récente en dernier.
        s.live.lock().unwrap().last_fg = visible[0];
        s.dirty.store(true, Ordering::SeqCst);
        std::thread::spawn(move || visible.iter().rev().for_each(|h| tasks::activate(*h)));
        return None;
    }
    let target = if it.windows.len() == 1 {
        let w = &it.windows[0];
        if w.hwnd == last && !w.minimized {
            // Capture fraîche juste avant la réduction : c'est elle qui « coule » dans le dock.
            if s.settings.genie {
                capture::capture(w.hwnd, CAPTURE_W);
            }
            tasks::minimize(w.hwnd);
            s.dirty.store(true, Ordering::SeqCst);
            return None;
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
    let minimized = it.windows.iter().any(|w| w.hwnd == target && w.minimized);
    if minimized && s.settings.genie && capture::info(target).is_some() {
        return Some(target);
    }
    activate_window(&s, target);
    None
}

#[derive(Serialize)]
struct GenieInfo {
    img: String,
    to: [i32; 4],
    dock: [i32; 4],
}

/// Image et position finale d'une fenêtre réduite, pour l'animation de restauration.
#[tauri::command]
fn genie_restore_info(s: State<AppState>, hwnd: isize) -> Option<GenieInfo> {
    if !s.settings.genie {
        return None;
    }
    let (img, _) = capture::info(hwnd)?;
    let to = capture::restore_rect(hwnd)?;
    Some(GenieInfo { img, to: rel(to), dock: dock_rect(&s) })
}

#[tauri::command]
fn show_window(s: State<AppState>, hwnd: isize) {
    activate_window(&s, hwnd);
}

/// Clic droit sur une vignette de fenêtre réduite.
#[tauri::command]
fn minimized_menu(app: AppHandle, s: State<AppState>, hwnd: isize) -> Result<(), String> {
    let e = |e: tauri::Error| e.to_string();
    let menu = Menu::new(&app).map_err(e)?;
    let title = s.live.lock().unwrap().wins.iter().find(|w| w.hwnd == hwnd).map(|w| w.title.clone()).unwrap_or_default();
    if !title.is_empty() {
        menu.append(&MenuItem::with_id(&app, "noop:", menu_label(&title), false, None::<&str>).map_err(e)?).map_err(e)?;
        menu.append(&PredefinedMenuItem::separator(&app).map_err(e)?).map_err(e)?;
    }
    menu.append(&MenuItem::with_id(&app, format!("act:{hwnd}"), "Restaurer", true, None::<&str>).map_err(e)?).map_err(e)?;
    menu.append(&MenuItem::with_id(&app, format!("close:{hwnd}"), "Fermer la fenêtre", true, None::<&str>).map_err(e)?)
        .map_err(e)?;
    if let Some(d) = app.get_webview_window("dock") {
        d.popup_menu(&menu).map_err(e)?;
    }
    Ok(())
}

/// Corbeille : ouvrir, ou menu (ouvrir / vider).
#[tauri::command]
fn trash_action(app: AppHandle, action: String) -> Result<(), String> {
    match action.as_str() {
        "open" => shell_open("shell:RecycleBinFolder".into(), None),
        "menu" => {
            let e = |e: tauri::Error| e.to_string();
            let menu = Menu::new(&app).map_err(e)?;
            menu.append(&MenuItem::with_id(&app, "trash:open", "Ouvrir", true, None::<&str>).map_err(e)?).map_err(e)?;
            let full = app.state::<AppState>().live.lock().unwrap().trash_full;
            menu.append(&MenuItem::with_id(&app, "trash:empty", "Vider la corbeille…", full, None::<&str>).map_err(e)?)
                .map_err(e)?;
            if let Some(d) = app.get_webview_window("dock") {
                d.popup_menu(&menu).map_err(e)?;
            }
        }
        _ => {}
    }
    Ok(())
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
    // Options ▸ (comme le menu Options du dock macOS)
    let target = reveal_target(&it);
    let login_ok = !it.launch.to_lowercase().starts_with("ms-settings:");
    let keep = CheckMenuItem::with_id(
        &app,
        if it.pinned { format!("unpin:{}", it.launch) } else { format!("pin:{}", it.id) },
        "Garder dans le Dock",
        true,
        it.pinned,
        None::<&str>,
    )
    .map_err(e)?;
    let login = CheckMenuItem::with_id(
        &app,
        format!("login:{}", it.id),
        "Ouvrir à l'ouverture de session",
        login_ok,
        login_ok && places::opens_at_login(&it.name),
        None::<&str>,
    )
    .map_err(e)?;
    let reveal = MenuItem::with_id(&app, format!("reveal:{}", it.id), "Afficher dans l'Explorateur", target.is_some(), None::<&str>)
        .map_err(e)?;
    let change = MenuItem::with_id(&app, format!("icon:{}", it.id), "Changer l'icône…", true, None::<&str>).map_err(e)?;
    let custom = s.icons_dir.join(format!("{}.png", item_stem(&s, &it))).is_file();
    let reset = MenuItem::with_id(&app, format!("iconreset:{}", it.id), "Rétablir l'icône d'origine", custom, None::<&str>)
        .map_err(e)?;
    let sep = PredefinedMenuItem::separator(&app).map_err(e)?;
    let opts = Submenu::with_items(&app, "Options", true, &[&keep, &login, &sep, &reveal, &change, &reset]).map_err(e)?;
    menu.append(&opts).map_err(e)?;
    menu.append(&PredefinedMenuItem::separator(&app).map_err(e)?).map_err(e)?;
    if it.windows.is_empty() {
        menu.append(&MenuItem::with_id(&app, format!("new:{}", it.id), "Ouvrir", true, None::<&str>).map_err(e)?).map_err(e)?;
    } else {
        for (id, label) in [
            (format!("new:{}", it.id), "Nouvelle fenêtre"),
            (format!("showall:{}", it.id), "Afficher toutes les fenêtres"),
            (format!("hide:{}", it.id), "Masquer"),
            (format!("closeall:{}", it.id), "Quitter"),
        ] {
            menu.append(&MenuItem::with_id(&app, id, label, true, None::<&str>).map_err(e)?).map_err(e)?;
        }
    }
    // Attribution exigée par macOSicons : créateur de l'icône + source.
    if let Some(c) = &it.icon.credit {
        menu.append(&PredefinedMenuItem::separator(&app).map_err(e)?).map_err(e)?;
        menu.append(&MenuItem::with_id(&app, "noop:", menu_label(c), false, None::<&str>).map_err(e)?).map_err(e)?;
    }
    if let Some(d) = app.get_webview_window("dock") {
        d.popup_menu(&menu).map_err(e)?;
    }
    Ok(())
}

/// Nom utilisé pour l'icône perso (<dossier d'icônes>/<nom>.png).
fn item_stem(s: &AppState, it: &DockItem) -> String {
    match it.id.strip_prefix("pin:") {
        Some(path) => s.pin_stems.lock().unwrap().get(path).cloned().unwrap_or_else(|| win::stem_lower(&it.launch)),
        None => win::stem_lower(&it.launch),
    }
}

/// Fichier à montrer dans l'Explorateur (cible du raccourci si c'en est un).
fn reveal_target(it: &DockItem) -> Option<String> {
    let l = it.launch.to_lowercase();
    if l.ends_with(".lnk") {
        return icons::lnk_target(&it.launch).filter(|t| Path::new(t).exists()).or(Some(it.launch.clone()));
    }
    let p = win::resolve_path(&it.launch).unwrap_or_else(|| it.launch.clone());
    Path::new(&p).exists().then_some(p)
}

fn save_folders(s: &AppState) {
    let f = s.folders.lock().unwrap();
    let _ = fs::write(&s.folders_store, serde_json::to_string_pretty(&*f).unwrap_or_default());
    drop(f);
    s.dirty.store(true, Ordering::SeqCst);
}

/// Clic sur un dossier du dock : ses éléments les plus récents, comme une pile macOS.
#[tauri::command]
fn folder_menu(app: AppHandle, id: String, more: bool) -> Result<(), String> {
    let Some(dir) = places::resolve_folder(&id) else { return Ok(()) };
    let e = |e: tauri::Error| e.to_string();
    let menu = Menu::new(&app).map_err(e)?;
    let items = places::recent_items(&dir, 15);
    if items.is_empty() {
        menu.append(&MenuItem::with_id(&app, "noop:", "Dossier vide", false, None::<&str>).map_err(e)?).map_err(e)?;
    }
    for p in items {
        let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        menu.append(
            &MenuItem::with_id(&app, format!("open:{}", p.display()), menu_label(&name), true, None::<&str>).map_err(e)?,
        )
        .map_err(e)?;
    }
    menu.append(&PredefinedMenuItem::separator(&app).map_err(e)?).map_err(e)?;
    menu.append(
        &MenuItem::with_id(&app, format!("open:{}", dir.display()), "Ouvrir dans l'Explorateur", true, None::<&str>).map_err(e)?,
    )
    .map_err(e)?;
    if more {
        menu.append(&MenuItem::with_id(&app, format!("unfolder:{id}"), "Retirer du Dock", true, None::<&str>).map_err(e)?)
            .map_err(e)?;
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
    menu.append(&MenuItem::with_id(app, "gd:start", "Menu Démarrer Windows", true, None::<&str>)?)?;
    menu.append(&MenuItem::with_id(app, "gd:taskmgr", "Gestionnaire des tâches", true, None::<&str>)?)?;
    menu.append(&MenuItem::with_id(app, "gd:taskbar", tb, true, None::<&str>)?)?;
    menu.append(&MenuItem::with_id(app, "gd:settings", "Réglages de GlassDock…", true, None::<&str>)?)?;
    menu.append(&MenuItem::with_id(app, "gd:addfolder", "Ajouter un dossier au Dock…", true, None::<&str>)?)?;
    menu.append(&MenuItem::with_id(app, "gd:icons", "Dossier d'icônes perso…", true, None::<&str>)?)?;
    if !macicons::enabled() {
        menu.append(&MenuItem::with_id(app, "gd:macosicons", "Obtenir une clé macOSicons (gratuite)…", true, None::<&str>)?)?;
    }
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
        "open" => shell_open(arg.to_string(), None),
        "unfolder" => {
            s.folders.lock().unwrap().retain(|f| f != arg);
            save_folders(&s);
        }
        "showall" => {
            if let Some(it) = find_item(&s, arg) {
                let hs: Vec<isize> = it.windows.iter().map(|w| w.hwnd).collect();
                std::thread::spawn(move || hs.iter().rev().for_each(|h| tasks::activate(*h)));
            }
        }
        "hide" => {
            if let Some(it) = find_item(&s, arg) {
                it.windows.iter().filter(|w| !w.minimized).for_each(|w| tasks::minimize(w.hwnd));
            }
        }
        "login" => {
            if let Some(it) = find_item(&s, arg) {
                let on = !places::opens_at_login(&it.name);
                let target = reveal_target(&it).unwrap_or(it.launch.clone());
                places::set_open_at_login(&it.name, &target, on);
            }
        }
        "reveal" => {
            if let Some(t) = find_item(&s, arg).as_ref().and_then(reveal_target) {
                shell_open("explorer.exe".into(), Some(format!("/select,\"{t}\"")));
            }
        }
        "icon" => {
            if let Some(it) = find_item(&s, arg) {
                let dest = s.icons_dir.join(format!("{}.png", item_stem(&s, &it)));
                let app = app.clone();
                std::thread::spawn(move || {
                    let Some(src) = places::pick(None, false, &format!("Nouvelle icône pour « {} »", it.name)) else { return };
                    let ok = fs::read(&src).map(|b| b.starts_with(b"\x89PNG")).unwrap_or(false);
                    if ok && fs::copy(&src, &dest).is_ok() {
                        app.state::<AppState>().dirty.store(true, Ordering::SeqCst);
                    }
                });
            }
        }
        "iconreset" => {
            if let Some(it) = find_item(&s, arg) {
                let _ = fs::remove_file(s.icons_dir.join(format!("{}.png", item_stem(&s, &it))));
                s.dirty.store(true, Ordering::SeqCst);
            }
        }
        "trash" => match arg {
            "open" => shell_open("shell:RecycleBinFolder".into(), None),
            "empty" => {
                let dock = s.dock_hwnd.load(Ordering::SeqCst);
                std::thread::spawn(move || shell::empty_recycle_bin(win::hwnd(dock)));
            }
            _ => {}
        },
        "gd" => match arg {
            "launcher" => toggle_launcher(app),
            "addfolder" => {
                let app = app.clone();
                std::thread::spawn(move || {
                    let Some(dir) = places::pick(None, true, "Dossier à ajouter au Dock") else { return };
                    let s = app.state::<AppState>();
                    let spec = dir.to_string_lossy().to_string();
                    {
                        let mut f = s.folders.lock().unwrap();
                        if f.iter().any(|x| x.eq_ignore_ascii_case(&spec)) {
                            return;
                        }
                        f.push(spec);
                    }
                    save_folders(&s);
                });
            }
            "start" => shell::send_combo(&[shell::VK_LWIN]),
            "icons" => {
                let _ = fs::create_dir_all(&s.icons_dir);
                shell_open(s.icons_dir.to_string_lossy().to_string(), None);
            }
            "macosicons" => shell_open("https://macosicons.com/developers".into(), None),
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

/// L'interface donne la position de la barre (elle s'élargit pendant le grossissement).
#[tauri::command]
fn set_bar(s: State<AppState>, x: f64, width: f64) {
    {
        let mut cur = s.bar_css.lock().unwrap();
        if (cur.0 - x).abs() < 0.25 && (cur.1 - width).abs() < 0.25 {
            return;
        }
        *cur = (x, width.clamp(60.0, 8000.0));
    }
    place_bar(&s, false);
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
    tauri::async_runtime::spawn_blocking(move || icons::system_icon_url(&path)).await.ok().flatten()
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
        // Icônes et captures servies localement : http://gdicon.localhost/…
        .register_uri_scheme_protocol("gdicon", |_ctx, req| {
            let r = tauri::http::Response::builder();
            match icons::serve(req.uri().path()) {
                Some(png) => r
                    .header("Content-Type", "image/png")
                    .header("Cache-Control", "max-age=31536000, immutable")
                    .header("Access-Control-Allow-Origin", "*")
                    .body(Cow::Owned(png)),
                None => r.status(404).body(Cow::Borrowed(&[][..])),
            }
            .unwrap()
        })
        .setup(|app| {
            let _ = APP.set(app.handle().clone());
            let dir = app.path().app_config_dir()?;
            fs::create_dir_all(&dir)?;
            let settings_path = dir.join("settings.json");
            let settings = load_settings(&settings_path);
            let store = dir.join("pinned.json");
            let pinned: Vec<Item> = fs::read_to_string(&store)
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or_else(first_run_pins);
            let folders_store = dir.join("folders.json");
            let folders: Vec<String> = fs::read_to_string(&folders_store)
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or_else(|| vec!["downloads".into()]);
            let est_width = (pinned.len() as f64 + 4.0) * (settings.icon_size + 8.0) + 100.0;
            let mon_w = {
                let m = shell::primary_monitor_rect();
                (m.right - m.left) as f64 / app.get_webview_window("dock").and_then(|d| d.scale_factor().ok()).unwrap_or(1.0)
            };
            let icons_dir = dir.join("icons");
            let _ = fs::create_dir_all(&icons_dir);
            macicons::init(dir.join("macosicons-cache"), &settings.macosicons_api_key, settings.macosicons_monthly_limit);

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
                fx_hwnd: AtomicIsize::new(0),
                bar_hwnd: AtomicIsize::new(0),
                bar_css: Mutex::new(((mon_w - est_width) / 2.0, est_width)),
                geo: Mutex::new(Geo::default()),
                icons_dir,
                folders: Mutex::new(folders),
                folders_store,
            });

            if settings.hide_windows_taskbar {
                shell::hide_taskbar();
            }

            // Fenêtre de l'effet génie : plein écran, transparente, ne prend ni le focus ni les clics.
            if let Some(fx) = app.get_webview_window("fx") {
                if settings.genie {
                    let _ = fx.set_ignore_cursor_events(true);
                    let fh = win::hwnd(fx.hwnd()?.0 as isize);
                    unsafe {
                        let ex = GetWindowLongPtrW(fh, GWL_EXSTYLE);
                        SetWindowLongPtrW(fh, GWL_EXSTYLE, ex | (WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0) as isize);
                    }
                    app.state::<AppState>().fx_hwnd.store(win::hval(fh), Ordering::SeqCst);
                    layout_fx(&app.state::<AppState>());
                    let _ = fx.show();
                    genie::disable_system_animation();
                    genie::start_hook();
                } else {
                    let _ = fx.close();
                }
            }

            // Fenêtre « verre » : le flou de la barre, sans contenu ni clics.
            let (_, tint) = settings.look();
            if let Some(bar) = app.get_webview_window("bar") {
                let bh = win::hwnd(bar.hwnd()?.0 as isize);
                let _ = bar.set_ignore_cursor_events(true);
                unsafe {
                    let ex = GetWindowLongPtrW(bh, GWL_EXSTYLE);
                    SetWindowLongPtrW(bh, GWL_EXSTYLE, ex | (WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0) as isize);
                }
                glass::apply_blur(bh, &settings.blur, tint);
                app.state::<AppState>().bar_hwnd.store(win::hval(bh), Ordering::SeqCst);
            }
            // Fenêtre des icônes : transparente, laisse passer les clics hors de la barre.
            let _ = dock.set_ignore_cursor_events(true);
            layout_dock(app.handle());
            // show() de Tauri (et pas ShowWindow) : rend aussi le WebView2 visible.
            if let Some(bar) = app.get_webview_window("bar") {
                let _ = bar.show();
            }
            let _ = dock.show();
            layout_dock(app.handle());

            if let Some(l) = app.get_webview_window("launcher") {
                let lh = win::hwnd(l.hwnd()?.0 as isize);
                glass::apply_blur(lh, &settings.blur, tint);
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
            let h = app.handle().clone();
            std::thread::spawn(move || hover_watch(h));

            if let Err(e) = app.global_shortcut().register(settings.hotkey.as_str()) {
                eprintln!("Raccourci {} indisponible : {e}", settings.hotkey);
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_dock,
            get_settings,
            activate_item,
            genie_restore_info,
            show_window,
            minimized_menu,
            trash_action,
            new_instance,
            item_menu,
            folder_menu,
            shell_action,
            set_bar,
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
