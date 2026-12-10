# GlassDock

Dock + lanceur translucides (acrylique) pour Windows 10/11, en Rust + Tauri v2. Aucun npm requis.

## Installation
1. Installer Rust (rustup) et les "Outils de build C++" de Visual Studio.
2. `cargo install tauri-cli --version "^2" --locked`
3. Dans ce dossier : `cargo tauri dev` (ou `cargo tauri build --no-bundle` pour un .exe).

## Utilisation
- Alt+Espace : ouvre le lanceur (apps du menu Démarrer, Bureau, Documents, Téléchargements, OneDrive).
- Entrée : ouvrir. Ctrl+Entrée : épingler une app au dock. Clic droit sur une tuile du dock : la retirer.
- Taper `:quit` dans le lanceur : quitte GlassDock.
- Les épingles sont sauvegardées dans pinned.json (dossier de config de l'appli).
- Pour la transparence : changer l'alpha (dernier chiffre) de "color" dans tauri.conf.json (plus bas = plus transparent).
