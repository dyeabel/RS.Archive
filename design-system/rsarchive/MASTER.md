# RS.Archive Design System (`MASTER.md`)

Derived from **Arke** (`https://github.com/Koimsurai/Arke.git`) and tuned for high-density archive management in **Operate** mode.

## 1. Visual Direction
- **Product:** RS.Archive — cross-platform desktop archive explorer & multi-threaded compressor.
- **Character:** Fast, exact, restrained. Zero promotional banners, zero gradient glow slop, zero emoji icons.
- **Surface Hierarchy:**
  - `frame` (`--rr-frame`): Outer window chrome, 48px top bar, and 248px collapsible sidebar.
  - `paper` (`--rr-paper`): Raised inner explorer sheet (`r_paper` 8px, `paper_gap` 4px from window edges) holding the path bar, context toolbar, sortable file table, and status strip.
  - `overlay` (`--rr-overlay`): Floating menus, dialogs, Quick Look preview pane, and Operation Center card.
- **States use dedicated semantic tokens — never opacity fade on interactive controls.**

## 2. Layout Proportions (Desktop Explorer Shell)
```
+-----------------------------------------------------------------------+
| [Nav < > ^]  [RS.Archive]   [Search in archive... Ctrl+F]   [-][[]][x]  |  48px Top Bar
+------------------+----------------------------------------------------+
| Quick Access     | [Path / Breadcrumb Omnibar]   [Format] [View] [?]  |  44px Pane Bar
|  > Home          |----------------------------------------------------|
|  > Desktop       | [Extract Here] [Extract To...] [Create] [Add] [T]  |  44px Action Bar
|  > Downloads     |----------------------------------------------------+------------------+
|                  | Name          | Size     | Packed   | Ratio | Date | Preview Pane     |
| Recent Archives  | > src/        | --       | --       | --    | ...  |                  |
|  * release.7z    |   Cargo.toml  | 2.4 KB   | 1.1 KB   | 54%   | ...  | [Syntax / Image] |
|  * backup.tar.gz |   logo.png    | 48.0 KB  | 46.2 KB  | 4%    | ...  | [Extract File]   |
|                  |----------------------------------------------------|------------------+
| Quick Filters    | 142 items (3 selected: 1.8 MB)  |  ZIP (AES-256)   |  28px Status Bar
+------------------+----------------------------------------------------+
                                            [ Operation Center Floating Card (MB/s, Cancel) ]
```

## 3. Component & Motion Discipline
- **Icons:** Arke-inspired flat multi-piece SVG file icons (`.zip`, `.rar`, `.7z`, `.tar`, `.gz`, `.zst`, folder, code, image, text, binary) + consistent 16px Lucide stroke-1.5 icons for UI controls.
- **Motion (GSAP + CSS):**
  - `FAST` (120ms) / `BASE` (180ms) `power2.out` / `cubic-bezier(0.22, 1, 0.36, 1)`.
  - Never animate row selection, keyboard navigation, sorting, or typing.
  - Use GSAP (`useGSAP` + `gsap.matchMedia()`) exclusively for: Preview Pane reveal, Operation Center mount/progress pulse-free bar transitions, and Dialog surface entrance (`y: 6 -> 0`, `autoAlpha: 0 -> 1`).
  - Always respect `(prefers-reduced-motion: reduce)`.
