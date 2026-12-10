#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};
use tauri::{AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, State, WindowEvent};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

const DOCK_H: f64 = 84.0;
// Distance (px logiques) entre le dock et le bas de l'écran. Laisse la place à la barre Windows.
const DOCK_BOTTOM_GAP: f64 = 64.0;

#[derive(Serialize, Deserialize, Clone)]
struct Item {
    name: String,
    path: String,
    kind: String, // app | file | folder | cmd
}

struct AppState {
    index: Mutex<Vec<Item>>,
    pinned: Mutex<Vec<Item>>,
    store: PathBuf,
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
    .map(|(n, p)| Item { name: n.to_string(), path: p.to_string(), kind: "app".into() })
    .collect()
}

fn place_dock(app: &AppHandle, n: usize) {
    let Some(w) = app.get_webview_window("dock") else { return };
    let width = (n.max(1) as f64) * 60.0 + 28.0;
    let _ = w.set_size(LogicalSize::new(width, DOCK_H));
    if let Ok(Some(m)) = w.primary_monitor() {
        let s = m.scale_factor();
        let x = m.position().x as f64 + (m.size().width as f64 - width * s) / 2.0;
        let y = m.position().y as f64 + m.size().height as f64 - (DOCK_H + DOCK_BOTTOM_GAP) * s;
        let _ = w.set_position(PhysicalPosition::new(x as i32, y as i32));
    }
}

fn after_change(app: &AppHandle, s: &AppState) {
    let p = s.pinned.lock().unwrap();
    let _ = fs::write(&s.store, serde_json::to_string_pretty(&*p).unwrap_or_default());
    let n = p.len();
    drop(p);
    place_dock(app, n);
    let _ = app.emit("pinned-changed", ());
}

fn item(name: String, p: &Path, kind: &str) -> Item {
    Item { name, path: p.to_string_lossy().to_string(), kind: kind.into() }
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
    // Dossiers redirigés par OneDrive (fréquent sur Windows en français)
    if let Ok(od) = std::env::var("OneDrive") {
        walk(Path::new(&od), 3, false, &mut v);
    }
    v
}

fn score(name: &str, q: &str) -> Option<i32> {
    if name == q { return Some(100); }
    if name.starts_with(q) { return Some(80); }
    if name.contains(q) { return Some(60); }
    let mut it = name.chars();
    for c in q.chars() {
        if !it.any(|n| n == c) { return None; }
    }
    Some(20)
}

#[tauri::command]
fn get_pinned(s: State<AppState>) -> Vec<Item> {
    s.pinned.lock().unwrap().clone()
}

#[tauri::command]
fn pin(app: AppHandle, s: State<AppState>, item: Item) {
    {
        let mut p = s.pinned.lock().unwrap();
        if p.iter().any(|i| i.path == item.path) { return; }
        p.push(item);
    }
    after_change(&app, &s);
}

#[tauri::command]
fn unpin(app: AppHandle, s: State<AppState>, path: String) {
    s.pinned.lock().unwrap().retain(|i| i.path != path);
    after_change(&app, &s);
}

#[tauri::command]
fn search(q: String, s: State<AppState>) -> Vec<Item> {
    let q = q.trim().to_lowercase();
    if q.is_empty() { return vec![]; }
    if q == ":quit" {
        return vec![Item { name: "Quitter GlassDock".into(), path: ":quit".into(), kind: "cmd".into() }];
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
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", &path])
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .spawn();
    }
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

fn main() {
    tauri::Builder::default()
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _sc, ev| {
                    if ev.state() == ShortcutState::Pressed {
                        toggle_launcher(app);
                    }
                })
                .build(),
        )
        .setup(|app| {
            let dir = app.path().app_config_dir()?;
            fs::create_dir_all(&dir)?;
            let store = dir.join("pinned.json");
            let pinned: Vec<Item> = fs::read_to_string(&store)
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or_else(default_pinned);
            let n = pinned.len();
            app.manage(AppState { index: Mutex::new(vec![]), pinned: Mutex::new(pinned), store });
            place_dock(app.handle(), n);

            let h = app.handle().clone();
            std::thread::spawn(move || {
                let v = build_index();
                *h.state::<AppState>().index.lock().unwrap() = v;
            });

            if let Some(l) = app.get_webview_window("launcher") {
                let l2 = l.clone();
                l.on_window_event(move |e| {
                    if let WindowEvent::Focused(false) = e {
                        let _ = l2.hide();
                    }
                });
            }
            app.global_shortcut().register("Alt+Space")?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![get_pinned, pin, unpin, search, launch, hide_launcher])
        .run(tauri::generate_context!())
        .expect("erreur au lancement de GlassDock");
}
