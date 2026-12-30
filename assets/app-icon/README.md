# FontCraft app icon

**Creature:** an engraved platypus, head and shoulders in three-quarter view, FontCraft's mascot.

**Style:** an engraving-style figure in the Crafting Apps tile: the platypus looks left, bill reaching
towards the left edge, on a full-bleed field, no frame or roundel. The body runs off the tile to the right
and the bottom, held back from the edge by a thin band of the field that follows the tile's corner.

**Palette** (exactly three colours):

| Colour | Hex | Used for |
|---|---|---|
| Ink | `#0b0b0c` | line work and contour |
| Paper | `#efe9dc` | the figure |
| FontCraft colour | `#d5af72` | the full-bleed field (sampled from the drawing) |

**Tile:** `viewBox="0 0 512 512"`, a rounded square with `rx=112`, clipped: the same tile as every
Crafting App. The macOS files add Apple's transparent margin (tile = 824/1024 of the canvas); Windows and
Linux use the tile edge to edge.

**Provenance:** the owner's original ArtCraft drawing (2048 px, already on the `rx=112` tile), keyed to the
palette and vectorised with potrace (field key: saturation > 64, the valley between this drawing's paper
and field; ink: luminance < 128; specks under 3 px dropped; the paper is pulled back under the ink where
the contour meets the field so no light hairline shows; the drawing's black backdrop outside the corner
arcs is replaced by the art just inside them, so the clip alone draws the corners). `fontcraft.svg` is the
canonical artwork. Licence: see `LICENSE.txt`.

## Files

| File | What |
|---|---|
| `fontcraft.svg` | master vector (traced at 2048 px) and the source for everything below |
| `fontcraft-small.svg` | lighter vector (traced at 1024 px) |
| `fontcraft-1024.png` | full tile, 1024 px (docs, store listings) |
| `fontcraft-macos-512.png` | tile with Apple's margin, 512 px (runtime Dock icon on macOS) |
| `fontcraft-menubar.svg` | the platypus as a silhouette in one colour, for the macOS menu bar: drawn by hand over `fontcraft.svg`, with the eye and the edge of the bill left open |
| `fontcraft-menubar-36.png` | that silhouette at 18 pt, twice as dense: black and transparent only, as macOS colours it (embedded by `apps/fontcraft/src/tray/icon.rs`) |
| `fontcraft.icns` | macOS icon set, 16 to 1024 px (`CFBundleIconFile`) |
| `fontcraft.ico` | Windows icon, 16 to 256 px (embed in the `.exe` from `build.rs`) |
| `hicolor/<size>/apps/ai.storyteller.fontcraft.png` | Linux theme icons, 16 to 512 px; use the 256 one as the runtime icon on Windows and Linux and the 128 one as the brand mark in the app bar |
| `hicolor/scalable/apps/ai.storyteller.fontcraft.svg` | Linux scalable icon (wraps the 512 px render because QtSvg drops the small trace's ink path) |

## Regenerate

Edit or replace `fontcraft.svg`, then run `packaging/icons.sh` (needs `resvg`;
`iconutil` on macOS for the `.icns`). It writes every PNG, the `.ico` (via `cargo xtask ico` in the checkout `ICO_PACKER_DIR` names, the packer the
sibling apps carry in `xtask/src/ico.rs`) and the `.icns`.
