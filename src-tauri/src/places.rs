//! Dossiers et raccourcis : dossiers connus (Téléchargements, Démarrage), éléments récents d'un dossier,
//! épingles de la barre des tâches Windows, sélecteur de fichier / dossier, ouverture à la connexion.

use std::path::{Path, PathBuf};
use std::time::SystemTime;
use windows::core::{Interface, GUID, PCWSTR, PWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, IPersistFile, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, IShellLinkW, SHGetKnownFolderPath, ShellLink, FOLDERID_Downloads,
    FOLDERID_Startup, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, KF_FLAG_DEFAULT, SIGDN_FILESYSPATH,
};

use crate::win::{ensure_com, wide};

fn take(p: PWSTR) -> Option<String> {
    if p.is_null() {
        return None;
    }
    unsafe {
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

fn known(id: &GUID) -> Option<PathBuf> {
    ensure_com();
    unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok().and_then(take).map(PathBuf::from) }
}

pub fn downloads() -> Option<PathBuf> {
    known(&FOLDERID_Downloads)
}

/// Dossier du dock : « downloads » (dossier connu) ou chemin, avec %VARIABLES% développées.
pub fn resolve_folder(spec: &str) -> Option<PathBuf> {
    if spec.eq_ignore_ascii_case("downloads") {
        return downloads();
    }
    let mut out = String::new();
    let mut rest = spec;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after.find('%') {
            Some(j) => {
                let name = &after[..j];
                out.push_str(&std::env::var(name).unwrap_or_else(|_| format!("%{name}%")));
                rest = &after[j + 1..];
            }
            None => {
                out.push_str(&rest[i..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    let p = PathBuf::from(out);
    p.is_dir().then_some(p)
}

/// Éléments les plus récents d'un dossier (fichiers et sous-dossiers, cachés exclus).
pub fn recent_items(dir: &Path, max: usize) -> Vec<PathBuf> {
    let mut v: Vec<(SystemTime, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().to_lowercase();
            !n.starts_with('.') && n != "desktop.ini" && !n.ends_with(".crdownload") && !n.ends_with(".part")
        })
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            let t = m.created().ok().max(m.modified().ok())?;
            Some((t, e.path()))
        })
        .collect();
    v.sort_by(|a, b| b.0.cmp(&a.0));
    v.into_iter().take(max).map(|x| x.1).collect()
}

/// Raccourcis épinglés à la barre des tâches Windows (repris à la première ouverture du dock).
pub fn taskbar_pins() -> Vec<PathBuf> {
    let Ok(appdata) = std::env::var("APPDATA") else { return vec![] };
    let dir = Path::new(&appdata).join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar");
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")))
        .collect();
    v.sort();
    v
}

/// Sélecteur Windows : un fichier PNG, ou un dossier.
pub fn pick(owner: Option<HWND>, folder: bool, title: &str) -> Option<PathBuf> {
    ensure_com();
    unsafe {
        let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let mut opts = dlg.GetOptions().ok()? | FOS_FORCEFILESYSTEM;
        if folder {
            opts |= FOS_PICKFOLDERS;
        } else {
            let specs = [COMDLG_FILTERSPEC { pszName: windows::core::w!("Image PNG"), pszSpec: windows::core::w!("*.png") }];
            dlg.SetFileTypes(&specs).ok()?;
        }
        dlg.SetOptions(opts).ok()?;
        let t = wide(title);
        let _ = dlg.SetTitle(PCWSTR(t.as_ptr()));
        dlg.Show(owner).ok()?;
        let item = dlg.GetResult().ok()?;
        item.GetDisplayName(SIGDN_FILESYSPATH).ok().and_then(|p| take(p)).map(PathBuf::from)
    }
}

// ---------- Ouvrir à l'ouverture de session (raccourci dans le dossier Démarrage) ----------

fn startup_link(name: &str) -> Option<PathBuf> {
    let clean: String = name.chars().map(|c| if r#"\/:*?"<>|"#.contains(c) { '_' } else { c }).collect();
    Some(known(&FOLDERID_Startup)?.join(format!("{clean} (GlassDock).lnk")))
}

pub fn opens_at_login(name: &str) -> bool {
    startup_link(name).is_some_and(|p| p.is_file())
}

pub fn set_open_at_login(name: &str, target: &str, on: bool) -> bool {
    let Some(link) = startup_link(name) else { return false };
    if !on {
        return std::fs::remove_file(&link).is_ok();
    }
    if target.to_lowercase().ends_with(".lnk") {
        return std::fs::copy(target, &link).is_ok();
    }
    ensure_com();
    unsafe {
        let Ok(sl) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) else { return false };
        let t = wide(target);
        if sl.SetPath(PCWSTR(t.as_ptr())).is_err() {
            return false;
        }
        let Ok(file) = sl.cast::<IPersistFile>() else { return false };
        let l = wide(&link.to_string_lossy());
        file.Save(PCWSTR(l.as_ptr()), true).is_ok()
    }
}
