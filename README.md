<p align="center">
  <a href="https://getartcraft.com/">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/storytold/stencilcraft/e2afb768cda4f1c8c7cebf81be6644172d8f3a79/docs/brand/artcraft-logo-white.svg">
      <img alt="ArtCraft" src="https://raw.githubusercontent.com/storytold/stencilcraft/e2afb768cda4f1c8c7cebf81be6644172d8f3a79/docs/brand/artcraft-logo.svg" width="200">
    </picture>
  </a>
</p>

<p align="center">
  <img src="assets/app-icon/hicolor/256x256/apps/ai.storyteller.fontcraft.png" width="128" height="128" alt="FontCraft app icon">
</p>

<h1 align="center">FontCraft</h1>

<p align="center">
  <b>An open-source font manager for the Craft App Suite, built in Rust.</b>
</p>

<p align="center">
  Organize fonts from your own folders, compare families and preview glyphs, and install
  fonts from the Google Fonts, Noto and Craft Fonts collections into the suite’s shared font store.
</p>

<p align="center">
  <img alt="Status: in active development" src="https://img.shields.io/badge/status-in%20active%20development-4677ba?style=flat-square">
  <img alt="Written in Rust" src="https://img.shields.io/badge/pure-Rust-b83a24?style=flat-square&amp;logo=rust&amp;logoColor=white">
  <img alt="Desktop platforms: macOS, Windows and Linux" src="https://img.shields.io/badge/desktop-macOS%20%C2%B7%20Windows%20%C2%B7%20Linux-555555?style=flat-square">
  <a href="#licence"><img alt="License: MIT OR Apache-2.0" src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-555555?style=flat-square"></a>
  <br>
  <a href="https://github.com/storytold/fontcraft/actions/workflows/ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/storytold/fontcraft/ci.yml?branch=main&amp;style=flat-square&amp;label=CI"></a>
  <a href="https://sonarcloud.io/project/overview?id=storytold_fontcraft"><img alt="Scanned by SonarCloud" src="https://img.shields.io/badge/Scanned_by-SonarCloud-4b9fd5?style=flat-square&amp;logo=sonarqubecloud&amp;logoColor=white"></a>
  <a href="https://coderabbit.ai"><img alt="Reviewed by CodeRabbit" src="https://img.shields.io/coderabbit/prs/github/storytold/fontcraft?style=flat-square&amp;label=Reviewed%20by%20CodeRabbit&amp;logo=coderabbit"></a>
</p>

<p align="center">
  <a href="https://discord.gg/artcraft"><img alt="Join the ArtCraft community on Discord" src="https://img.shields.io/badge/Join%20us%20on%20Discord-5865F2?style=for-the-badge&amp;logo=discord&amp;logoColor=white" height="40"></a>
</p>

<p align="center">
  <a href="#building"><b>Build FontCraft from source</b></a> ·
  <a href="#the-crafting-apps">The Crafting Apps</a> ·
  <a href="https://getartcraft.com/">ArtCraft</a>
</p>

## What it does

- **Library**: your own font folders, read where they are; nothing is copied. Add a folder with
  Add Folder or by dropping it on the window; the library lists its fonts by family and watches it
  for changes. The sidebar has the library's views:
  - **Folders**: each library folder and the folders inside it.
  - **Collections**: named sets of families, each with a colour.
  - **Tags**: labels you put on families. Families also get automatic tags from their design
    (serif, sans, mono, light, condensed, high contrast and others).
  - **Favourites**: families you starred, from a card's star or the family's menu.
  - **Smart filters**: saved searches by name, designer, class, tag, script, format, number of
    styles or date added, which stay up to date as the library changes.

  Drag families onto a collection, a tag or Favourites in the sidebar to add them there.
  **Search** finds families by name in the view shown, and names the collections, tags, smart
  filters and folders that match. Families show as a **list** of full sample lines or as **tiles**
  with a few letters each; a family's **styles list** shows each style with its state and a switch
  to activate it; set the sample text, size and order in the toolbar. Find (Cmd or Ctrl+F)
  goes to the search field.
- **Browse**: the Google Fonts, Noto and Craft Fonts collections, from indexes built into the app, so browsing
  and searching work offline. Search by name, and filter by category, language (by its English
  name or its own name), script, source and install state. Set the sample text and size.
- **Installed**: the fonts installed on the computer show in the library beside your folders'
  fonts, and every family names where it comes from: its folder, the system, or the collection
  it was downloaded from. The sidebar's Sources list each collection with how many of its
  families are installed, the system's fonts, and Your Folders. Installed fonts are always
  available, so activation leaves them alone.
- **Details**: every style of a family in its own face, its designer, licence, scripts and
  languages, with Install and Remove for each style.
- **Install and remove** with progress. Installed fonts go to the suite's font store, a folder
  every Craft app reads:

  | Platform | Folder |
  |---|---|
  | macOS | `~/Library/Application Support/Craft Fonts` |
  | Windows | `%LOCALAPPDATA%\Craft Fonts` |
  | Linux and the BSDs | `$XDG_DATA_HOME/craft-fonts` (`~/.local/share/craft-fonts`) |

  The FontCraft Flatpak shares the host's `craft-fonts` folder with native Craft apps.
  Other Flatpak apps need access to that folder to see fonts kept in Craft apps only.

  A family can also be made available to every other program on the computer.

The app follows the theme, mode and sizes chosen in any Craft app (the portable version has its
own, see below), and shows its interface in the system's language where it has translations
(English otherwise).

## Looking at a family

The details pane beside the library has a tab for each way to look at the selected family. A tab
shows only for families it applies to.

| Tab | Shows |
|---|---|
| Styles | Every style in its own face, with a switch to activate it |
| Info | What the files say: names, designer, licence, scripts, languages, colour tables, problems found |
| Glyphs | Every character and glyph. Search by character, code point or glyph name; double-click or Enter copies a character, and a cell's menu copies its character or code point |
| Waterfall | The sample at sizes from 8 to 120 points |
| Tester | Text you type, set in the font, at the size and alignment you choose |
| Variable | The axes of a variable style as sliders, its named instances, and Reset |

The preview tabs share one style choice, the axis positions set in Variable, and the OpenType
features turned on with the Features button, so each tab shows the same in-between style.

The preview toolbar over the families sets the text and size of every sample. Its Samples menu
offers preset texts, and its script menu shows each family in a chosen script's sentence.

**Compare** (in the toolbar, or the menu of a selection) puts two to six families on one sheet, in rows
or in columns, with the same text, size and features. Each member has its own style and, for a
variable style, its own axes. **Guides** draws the baseline, x-height and cap-height across each
member. A member without a feature that is turned on says so under its name ("No Small
capitals").

Colour fonts draw in colour when their glyphs are COLR, sbix or CBDT. SVG glyphs are not drawn;
such a font shows its outline glyphs, and Info names the SVG table as not shown. A font with
bitmap glyphs only and no outlines, as some emoji fonts are, is not listed.

## System tray and menu bar

On Windows, closing the window keeps FontCraft running, with an icon in the system tray. Click the
icon, or start FontCraft again, to get the window back. To quit, right-click the icon and choose Quit
FontCraft, or use File › Quit. If FontCraft starts at sign-in, it starts in the tray, without a window.
Turn this off in Settings › Start-up › Close to system tray, and closing the window quits.

On macOS, closing the window keeps FontCraft running with its icon in the menu bar, and takes its icon
out of the Dock. To get the window back, click the icon and choose Show FontCraft, or open FontCraft
again. To quit, choose Quit FontCraft from the icon or press ⌘Q. If FontCraft starts at sign-in, it
starts in the menu bar, without a window. Turn this off in Settings › Start-up › Close to menu bar, and
closing the window quits.

The icon's menu also turns fonts on and off without opening the window:

- Deactivate All Fonts turns off every font FontCraft activated.
- Collections lists your collections. A check mark shows that all of a collection's fonts that can be
  activated are on. On macOS, a dash shows that only some are. Picking a collection does what its
  switch in the sidebar does.

When FontCraft has something to ask, such as before it activates many fonts at once, or an error to
report, it shows the window.

## Activation

Activating a font makes it available to every program on the computer, from the file where it
is. Nothing in your folders is copied, moved or deleted. Activate or deactivate a family, a
selection, a collection, a tag or a folder from a tile's button, a context menu or Cmd or Ctrl+Shift+A. Active
fonts stay active when the app quits, unless you turn on "Deactivate all fonts when the app quits"
in Settings (the Settings button on the rail at the window's edge, or Cmd or Ctrl+,).

- **macOS**: fonts are on until you log out. The app turns them back on when it starts.
- **Windows**: fonts are active for your user and stay on. A file of an active font can't be
  moved or renamed until the font is deactivated.
- **Linux**: the app links the files in `~/.local/share/fonts/fontcraft`. Programs that
  are already running may need a restart. Flatpak and Snap programs may not see the fonts.

Damaged fonts are never activated. A web font (WOFF, WOFF2) that has no family name inside is
activated under its file name; its file is not changed. The app asks first when that name is one of
an installed font (`arial-bold` counts as Arial Bold), or on Linux one that programs use for a default
font, such as `serif`. It also asks when a font has the PostScript name of a different installed font.
The font is activated only if you choose "Activate anyway". When its own PostScript name is that of a
different font that comes with the system, the app never activates it. A folder that is not connected
keeps its active fonts waiting, and the library says so.

### Fonts of the documents you open

FontCraft can activate the fonts a document needs when you open it in another app. Turn on "Activate
fonts when a document needs them" in Settings › Activation; it is off at first. While FontCraft runs it
then lists the document's fonts that aren't active, those in your library apart from those it can
download, and asks. "Ask before activating" turns the question off. Fonts activated this way stay
active like any other. Some apps show them only once you open the document again.

It reads the font names of Word, Excel, PowerPoint, OpenDocument, RTF, PDF (fonts that aren't
embedded), SVG, Photoshop, InDesign, IDML and Affinity files, CorelDRAW files of versions 7 to 15, and
Illustrator files that list their fonts. Settings says when a document could not be read.

- **Windows**: FontCraft follows the list of recently opened files, and programs started with a
  document. With "Show recently opened items" off in Windows, only the second works.
- **Linux**: the same, with the desktop's list of recent files. Not in a Flatpak.
- **macOS**: not available.

To deactivate everything without opening the app, for example in an uninstaller, run
`fontcraft --deactivate-all`.

## Portable version

The portable zip for Windows keeps everything of its own beside `fontcraft.exe`, in the folder
`config`: the settings, collections and tags, the library's index, its themes, the record of the
fonts you activated, and the fonts you download in the app with their previews. Apart from the
fonts you install for other programs (below), it writes nothing to `AppData`. Copy the whole folder
to move FontCraft or to update it by hand.

- The fonts of your library stay in your own folders.
- Fonts you activate are registered with Windows for your user, as other programs could not see
  them otherwise. Deactivate them before you delete the folder. On another computer FontCraft
  starts with no active fonts, and copies no font there by itself.
- Fonts you install from the catalogue for other programs (the default, and "Make available to all
  apps") are also copied to the Windows user font folder in `AppData`,
  `%LOCALAPPDATA%\Microsoft\Windows\Fonts\Craft`. Deactivating doesn't remove those copies: remove
  the fonts in FontCraft, or keep them in Craft apps only, before you delete the folder.
- It has its own theme and downloaded fonts, not those the other Craft apps share, and its own
  "Allow font downloads" and font preview settings. The first start takes over those of the user's
  font store, if it has any; changing them here changes nothing in the other Craft apps.
- "Start at sign-in" in Settings is kept by Windows, not in the folder: turn it off before you
  delete the folder.

## Network use

The app looks for a newer version of itself when it starts, and when you choose Check for Updates in
the Help menu or in Settings › About. It downloads an update only when you ask for it.

Font downloads are allowed by default, and no font is downloaded at startup. Turn off "Allow font
downloads" to stop them. The setting belongs to the font store, so it holds for every Craft app
that shares the suite's store (the portable version has its own, see above), and a choice you make is
kept. Files come from the preview service below, else from
each collection's repositories at the commit its index records, through jsDelivr (raw GitHub as
the fallback), and each is checked against the index's size and sha256 before it is used.

A font preview service draws samples of fonts you haven't installed. The app uses the suite's font
mirror, `https://fonts.artcraft.build`, unless `CRAFT_FONT_PREVIEW_URL=https://…` or the setting in
a Craft app names another service. The app fetches small preview subsets of the fonts on screen
without asking, unless the suite's font store settings turn previews off. When the sample text you
typed or chose needs characters those subsets lack, the request names the characters of that text,
each once and in code order, not the text itself.

## Building

FontCraft is in development. There is no published installer yet; run it from source:

```sh
git clone https://github.com/storytold/fontcraft.git
cd fontcraft
cargo run -p fontcraft --release
```

Optional build inputs, absolute paths to local checkouts:

| Variable | Effect |
|---|---|
| `CRAFT_FONTS_DIR` | A [craft-fonts](https://github.com/storytold/craft-fonts) checkout: its interface faces are embedded, so non-Latin interface text draws without system fonts |
| `CRAFT_I18N_DIR` | A [craft-i18n](https://github.com/storytold/craft-i18n) checkout: its translations for the app are embedded |

Without them the app builds and runs; missing translations show in English.

`fontcraft --version` prints `fontcraft <version>`.

## The Crafting Apps

Explore the other public apps from the ArtCraft team. For downloads and release status, see each project’s page.

| | App | What it's for | Code | Learn more |
|:-:|---|---|---|---|
| <img src="https://raw.githubusercontent.com/storytold/anicraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.anicraft.png" alt="" width="32" height="32"> | **AniCraft** | 2D vector animation | [GitHub: AniCraft](https://github.com/storytold/anicraft) | [Website](https://getartcraft.com/apps/anicraft) |
|  | **ArtCraft** | AI-assisted image and video creation | [GitHub: ArtCraft](https://github.com/storytold/artcraft) | [Website](https://getartcraft.com/) |
| <img src="https://raw.githubusercontent.com/storytold/craft-launcher/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.artcraft-launcher.png" alt="" width="32" height="32"> | **ArtCraft Launcher** | Discover and install Craft apps | [GitHub: ArtCraft Launcher](https://github.com/storytold/craft-launcher) | [Releases](https://github.com/storytold/craft-launcher/releases) |
| <img src="https://raw.githubusercontent.com/storytold/cadcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.cadcraft.png" alt="" width="32" height="32"> | **CADCraft** | Computer-aided design and drafting | [GitHub: CADCraft](https://github.com/storytold/cadcraft) | [Website](https://getartcraft.com/apps/cadcraft) |
| <img src="https://raw.githubusercontent.com/storytold/craft-anything/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.craft-anything.png" alt="" width="32" height="32"> | **Craft Anything** | Inspect and build software | [GitHub: Craft Anything](https://github.com/storytold/craft-anything) | [Website](https://getartcraft.com/apps/craft-anything) |
| <img src="https://raw.githubusercontent.com/storytold/deckcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.deckcraft.png" alt="" width="32" height="32"> | **DeckCraft** | Presentations and slide decks | [GitHub: DeckCraft](https://github.com/storytold/deckcraft) | [Website](https://getartcraft.com/apps/deckcraft) |
| <img src="https://raw.githubusercontent.com/storytold/designcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.designcraft.png" alt="" width="32" height="32"> | **DesignCraft** | Page layout and publishing | [GitHub: DesignCraft](https://github.com/storytold/designcraft) | [Website](https://getartcraft.com/apps/designcraft) |
| <img src="https://raw.githubusercontent.com/storytold/effectcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.effectcraft.png" alt="" width="32" height="32"> | **EffectCraft** | Motion graphics and compositing | [GitHub: EffectCraft](https://github.com/storytold/effectcraft) | [Website](https://getartcraft.com/apps/effectcraft) |
| <img src="https://raw.githubusercontent.com/storytold/figcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.figcraft.png" alt="" width="32" height="32"> | **FigCraft** | Interface design and prototyping | [GitHub: FigCraft](https://github.com/storytold/figcraft) | [Website](https://getartcraft.com/apps/figcraft) |
| <img src="https://raw.githubusercontent.com/storytold/filmcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.filmcraft.png" alt="" width="32" height="32"> | **FilmCraft** | Video editing, color and sound | [GitHub: FilmCraft](https://github.com/storytold/filmcraft) | [Website](https://getartcraft.com/apps/filmcraft) |
| <img src="https://raw.githubusercontent.com/storytold/gridcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.gridcraft.png" alt="" width="32" height="32"> | **GridCraft** | Spreadsheets and data | [GitHub: GridCraft](https://github.com/storytold/gridcraft) | [Website](https://getartcraft.com/apps/gridcraft) |
| <img src="https://raw.githubusercontent.com/storytold/lightcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.lightcraft.png" alt="" width="32" height="32"> | **LightCraft** | Photo organization and RAW development | [GitHub: LightCraft](https://github.com/storytold/lightcraft) | [Website](https://getartcraft.com/apps/lightcraft) |
| <img src="https://raw.githubusercontent.com/storytold/loopcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.loopcraft.png" alt="" width="32" height="32"> | **LoopCraft** | Beats, patterns and songs | [GitHub: LoopCraft](https://github.com/storytold/loopcraft) |  |
| <img src="https://raw.githubusercontent.com/storytold/materialcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.materialcraft.png" alt="" width="32" height="32"> | **MaterialCraft** | Procedural materials | [GitHub: MaterialCraft](https://github.com/storytold/materialcraft) | [Website](https://getartcraft.com/apps/materialcraft) |
| <img src="https://raw.githubusercontent.com/storytold/pdfcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.pdfcraft.png" alt="" width="32" height="32"> | **PdfCraft** | Read and edit PDFs | [GitHub: PdfCraft](https://github.com/storytold/pdfcraft) | [Website](https://getartcraft.com/apps/pdfcraft) |
| <img src="https://raw.githubusercontent.com/storytold/photocraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.photocraft.png" alt="" width="32" height="32"> | **PhotoCraft** | Image editing | [GitHub: PhotoCraft](https://github.com/storytold/photocraft) | [Website](https://getartcraft.com/apps/photocraft) |
| <img src="https://raw.githubusercontent.com/storytold/soundcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.soundcraft.png" alt="" width="32" height="32"> | **SoundCraft** | Audio recording and editing | [GitHub: SoundCraft](https://github.com/storytold/soundcraft) | [Website](https://getartcraft.com/apps/soundcraft) |
| <img src="https://raw.githubusercontent.com/storytold/stencilcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.stencilcraft.png" alt="" width="32" height="32"> | **StencilCraft** | Stencil design and cutting preparation | [GitHub: StencilCraft](https://github.com/storytold/stencilcraft) |  |
| <img src="https://raw.githubusercontent.com/storytold/texturecraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.texturecraft.png" alt="" width="32" height="32"> | **TextureCraft** | 3D texture painting | [GitHub: TextureCraft](https://github.com/storytold/texturecraft) | [Website](https://getartcraft.com/apps/texturecraft) |
| <img src="https://raw.githubusercontent.com/storytold/vectorcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.vectorcraft.png" alt="" width="32" height="32"> | **VectorCraft** | Vector illustration | [GitHub: VectorCraft](https://github.com/storytold/vectorcraft) | [Website](https://getartcraft.com/apps/vectorcraft) |
| <img src="https://raw.githubusercontent.com/storytold/wordcraft/main/assets/app-icon/hicolor/64x64/apps/ai.storyteller.wordcraft.png" alt="" width="32" height="32"> | **WordCraft** | Word processing and documents | [GitHub: WordCraft](https://github.com/storytold/wordcraft) | [Website](https://getartcraft.com/apps/wordcraft) |

## Licence

MIT OR Apache-2.0, at your option. Bundled material and its licences: [`NOTICE`](NOTICE) and
[`ATTRIBUTION.md`](ATTRIBUTION.md).
