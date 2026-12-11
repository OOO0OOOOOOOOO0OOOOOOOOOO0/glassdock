# GlassDock

Shell de bureau translucide pour Windows 10/11, en Rust + Tauri v2 : un dock qui **remplace la barre des tâches**.
Aucun npm requis. Inspiré des shells open source Cairo Shell, RetroBar / ManagedShell et Seelen UI.

## Ce que fait GlassDock
- **Masque la barre des tâches Windows** (toutes les barres, multi-écran) et la réaffiche en quittant.
- **Réserve le bas de l'écran** (AppBar) : les fenêtres maximisées s'arrêtent au-dessus du dock.
- **Vraies icônes** des applis épinglées et de **toutes les fenêtres ouvertes** (applis UWP comprises).
- Indicateur sous chaque appli ouverte, trait coloré pour l'appli active, trait plus large si plusieurs fenêtres.
- **Clic** : ouvre / met au premier plan / minimise ; avec plusieurs fenêtres, passe de l'une à l'autre.
- **Clic molette** : nouvelle fenêtre. **Clic droit** : liste des fenêtres, épingler/désépingler, fermer.
- **Glisser-déposer** pour réordonner les épingles.
- Bouton Démarrer (menu Windows), recherche (lanceur), paramètres rapides (Win+A), horloge (Win+N),
  « Afficher le bureau » tout à droite.
- Se cache automatiquement quand une appli est en plein écran (jeux, vidéos).
- Flou acrylique qui **reste actif même quand le dock n'a pas le focus**, coins arrondis (flou compris).

## Installation
1. Installer Rust (rustup) et les « Outils de build C++ » de Visual Studio.
2. `cargo install tauri-cli --version "^2" --locked`
3. Dans ce dossier : `cargo tauri dev` (ou `cargo tauri build --no-bundle` pour un .exe).

Un .exe compilé est aussi produit à chaque push par GitHub Actions (onglet *Actions* → artefact `glassdock-windows`).

## Utilisation
- **Alt+Espace** : lanceur (applis du menu Démarrer, Bureau, Documents, Téléchargements, OneDrive).
  Entrée : ouvrir. Ctrl+Entrée : épingler au dock. Taper `:quit` : quitter GlassDock.
- **Clic droit sur le bouton Démarrer** (ou sur le fond du dock) : menu GlassDock —
  gestionnaire des tâches, afficher/masquer la barre Windows (pour accéder aux icônes de la zone de notification),
  réglages, quitter.

## Réglages
Fichier `%APPDATA%\dev.glassdock.app\settings.json` (s'ouvre depuis le menu GlassDock). Relancer après modification.

| Clé | Défaut | Rôle |
| --- | --- | --- |
| `hide_windows_taskbar` | `true` | Masquer la barre des tâches Windows |
| `reserve_space` | `true` | Les fenêtres maximisées ne passent pas sous le dock |
| `hide_on_fullscreen` | `true` | Cacher le dock en plein écran |
| `blur` | `"acrylic"` | `"acrylic"`, `"blur"` (plus léger) ou `"none"` |
| `tint` | `[18, 20, 28, 120]` | Teinte du verre `[r, g, b, alpha]` — alpha plus bas = plus transparent |
| `bottom_margin` | `8` | Espace sous le dock (px) |
| `hotkey` | `"Alt+Space"` | Raccourci du lanceur |

Les épingles sont dans `pinned.json`, dans le même dossier.

## Si la barre des tâches Windows reste cachée
GlassDock la réaffiche quand on quitte normalement (menu, `:quit`, Ctrl+C dans le terminal).
Un `taskkill /F` ou un plantage ne lui laisse pas le temps : dans ce cas, au choix :
- relancer GlassDock puis le quitter par le menu ;
- `src-tauri\target\debug\glassdock.exe --restore-taskbar` (ou `release`) ;
- redémarrer l'Explorateur : `taskkill /f /im explorer.exe` puis `start explorer`.
