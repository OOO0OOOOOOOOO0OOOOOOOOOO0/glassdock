# GlassDock

Shell de bureau translucide pour Windows 10/11, en Rust + Tauri v2 : un dock qui **remplace la barre des tâches**.
Aucun npm requis. Inspiré des shells open source Cairo Shell, RetroBar / ManagedShell et Seelen UI.

## Ce que fait GlassDock
- **Dock façon macOS** : **grossissement des icônes sous la souris** (la barre s'élargit), **étiquette** du nom
  au survol, verre clair ou sombre selon le thème Windows, point sous les applis ouvertes, séparateurs,
  lanceur à gauche, **fenêtres réduites en vignettes** à droite, **corbeille** (pleine / vide, vider).
- **Tirer une icône hors du dock** la retire (avec le petit « pouf »).
- **Dossier Téléchargements** dans le dock (et vos propres dossiers : menu GlassDock → « Ajouter un dossier
  au Dock… ») : un clic affiche les éléments les plus récents, comme une pile macOS.
- **Menu d'une appli façon macOS** : Options ▸ (Garder dans le Dock, Ouvrir à l'ouverture de session,
  Afficher dans l'Explorateur, Changer l'icône… / Rétablir), Nouvelle fenêtre, Afficher toutes les fenêtres,
  Masquer, Quitter.
- Clic sur une appli ouverte en arrière-plan : **toutes ses fenêtres** reviennent devant.
- Premier lancement : le dock reprend les **applis épinglées à votre barre des tâches** Windows.
- **Icônes de [macosicons.com](https://macosicons.com)** (avec votre clé API gratuite), sinon icônes Windows
  posées sur une plaque. Vos propres PNG passent avant tout (dossier `icons`).
- **Animation génie** à la réduction et à la restauration des fenêtres, comme sur macOS.
- **Masque la barre des tâches Windows** (toutes les barres, multi-écran) et la réaffiche en quittant.
- **Réserve le bas de l'écran** (AppBar) : les fenêtres maximisées s'arrêtent au-dessus du dock.
- **Clic** : ouvre (avec rebond) / met au premier plan / réduit ; avec plusieurs fenêtres, passe de l'une à l'autre.
- **Clic molette** : nouvelle fenêtre. **Clic droit** : liste des fenêtres, épingler/désépingler, fermer.
- **Glisser-déposer** pour réordonner les épingles. Clic droit sur le lanceur : menu GlassDock
  (menu Démarrer Windows, gestionnaire des tâches, réglages…).
- Horloge (clic : notifications, clic droit : paramètres rapides).
- Se cache automatiquement quand une appli est en plein écran (jeux, vidéos).
- Flou acrylique qui **reste actif même quand le dock n'a pas le focus**.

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
| `tint` | `[28, 30, 38, 110]` | Teinte du verre `[r, g, b, alpha]` si `theme` vaut `"custom"` |
| `bottom_margin` | `6` | Espace sous le dock (px) |
| `hotkey` | `"Alt+Space"` | Raccourci du lanceur |
| `icon_size` | `52` | Taille des icônes (px) |
| `corner_radius` | `18` | Rayon des coins du dock (px) |
| `macosicons_api_key` | `""` | Votre clé macOSicons (vide = icônes Windows) |
| `macosicons_monthly_limit` | `50` | Requêtes macOSicons max par mois |
| `icon_queries` | `{}` | Nom à chercher pour un exe, ex. `{"code": "Visual Studio Code"}` |
| `genie` | `true` | Animation génie (coupe l'animation de réduction de Windows pendant que GlassDock tourne) |
| `genie_ms` | `560` | Durée de l'animation génie (ms) |
| `magnification` | `true` | Grossissement des icônes sous la souris |
| `magnify_scale` | `1.75` | Taille max d'une icône grossie (× `icon_size`) |
| `theme` | `"auto"` | `"auto"` (suit Windows), `"light"`, `"dark"`, ou `"custom"` pour utiliser `tint` |
| `show_minimized` / `show_trash` / `show_clock` | `true` | Vignettes des fenêtres réduites / corbeille / horloge |

Les épingles sont dans `pinned.json`, dans le même dossier.

## Icônes macOS (macosicons.com)
1. Créez un compte sur [macosicons.com/developers](https://macosicons.com/developers) et copiez votre clé API
   (gratuite : 50 requêtes par mois, largement assez : chaque appli ne coûte qu'une requête par mois).
2. Collez-la dans `macosicons_api_key` (`settings.json`) et relancez GlassDock.

Les icônes sont téléchargées une fois et gardées 30 jours au plus dans `macosicons-cache`.
Le créateur de chaque icône est crédité dans le clic droit de l'icône.
Conformément aux [conditions de l'API](https://macosicons.com/developers/terms) : les icônes restent la
propriété de leurs créateurs, l'attribution doit être conservée, et elles ne peuvent pas être revendues.
Chaque utilisateur utilise sa propre clé (aucune clé n'est fournie avec GlassDock).

**Icônes perso** : déposez `<nom de l'exe>.png` (ex. `chrome.png`, `explorer.png`, `trash.png`,
`trash_full.png`, `launchpad.png`) dans le dossier `icons` (menu GlassDock → « Dossier d'icônes perso »).

## Si la barre des tâches Windows reste cachée
GlassDock la réaffiche quand on quitte normalement (menu, `:quit`, Ctrl+C dans le terminal).
Un `taskkill /F` ou un plantage ne lui laisse pas le temps : dans ce cas, au choix :
- relancer GlassDock puis le quitter par le menu ;
- `src-tauri\target\debug\glassdock.exe --restore-taskbar` (ou `release`) — remet aussi l'animation
  de réduction de Windows ;
- redémarrer l'Explorateur : `taskkill /f /im explorer.exe` puis `start explorer`.
