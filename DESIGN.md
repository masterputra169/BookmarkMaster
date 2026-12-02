# BookmarkMaster Design System (`DESIGN.md`)

> **Aesthetic Direction**: Style B — **Precision Software Craft** (adapted from Linear's `DESIGN.md` via `VoltAgent/awesome-design-md`).  
> Built for long, eye-comfortable reading and triage sessions on native Windows desktop (`egui` / `eframe`), with dual-mode mastery across **Eye-Comfortable Deep Carbon Dark Mode** and **Layered Cool Mist Light Mode**.

---

## 1. Visual Theme & Atmosphere

BookmarkMaster is a high-density personal knowledge & media triage workstation. The interface prioritizes:
- **Calm, zero-glare Dark Mode** using stepped blue-carbon neutrals (never harsh `#000000` void) paired with soft off-white ink (`#edf0f5`) and crisp 1px hairlines.
- **Layered, non-plain Light Mode** using a Cool Mist canvas (`#edf1f7`), Slate sidebar (`#e2e7f0`), and pure-white elevated cards (`#ffffff`) with crisp `#ccd5e3` hairlines and subtle shadows so every surface boundary is immediately legible.
- **Single signature brand accent** — Linear Indigo (`#5e6ad2` dark / `#4f5bd5` light) — reserved for primary actions, active navigation, and leading chart bars.
- **Restraint over decoration**: zero neon glows, zero rainbow gradients, zero decorative icon tiles. Depth comes from surface stepping, 1px hairline borders, subtle top-edge inner highlights (dark), and soft elevation shadows (light).

---

## 2. Color Palette & Semantic Tokens

### Dark Mode (Eye-Comfortable Deep Carbon)
| Token | Hex | RGB | Role |
|---|---|---|---|
| `sidebar` | `#0c0e12` | `(12, 14, 18)` | Left navigation rail & Windows DWM titlebar |
| `bg` | `#111318` | `(17, 19, 24)` | Main viewport canvas |
| `surface` | `#171a22` | `(23, 26, 34)` | Primary cards, list rows, detail panels |
| `surface_hover` | `#1f2430` | `(31, 36, 48)` | Hovered cards, active list selection |
| `surface_elevated` | `#222836` | `(34, 40, 54)` | Popovers, dropdown menus, floating toasts |
| `input_bg` | `#0e1015` | `(14, 16, 21)` | Text inputs, recessed chart wells |
| `inset` | `#1d222d` | `(29, 34, 45)` | Segmented tab tracks, secondary buttons, neutral chips |
| `border` | `#262b36` | `(38, 43, 54)` | Standard 1px hairline border |
| `border_hover` | `#363d4d` | `(54, 61, 77)` | Hovered/focused 1px border |
| `text` | `#edf0f5` | `(237, 240, 245)` | Primary readable ink (non-glaring) |
| `text_secondary` | `#a1aab9` | `(161, 170, 185)` | Body labels, descriptions, inactive tabs |
| `muted` | `#6f788a` | `(111, 120, 138)` | Timestamps, secondary metadata, hints |
| `accent` | `#5e6ad2` | `(94, 106, 210)` | Signature Linear Indigo primary CTA & active states |
| `accent_hover` | `#7582ea` | `(117, 130, 234)` | Accent hover state |
| `ok` / `warn` / `err` / `info` | `#3dd68c` / `#e8b349` / `#eb5c5f` / `#52a8ff` | — | Semantic status indicators & pills |

### Light Mode (Layered Cool Mist & Crisp Paper)
| Token | Hex | RGB | Role |
|---|---|---|---|
| `sidebar` | `#e2e7f0` | `(226, 231, 240)` | Cool slate navigation rail & Windows DWM titlebar |
| `bg` | `#edf1f7` | `(237, 241, 247)` | Cool mist canvas (creates crisp contrast against white cards) |
| `surface` | `#ffffff` | `(255, 255, 255)` | Elevated pure-white cards with shadow + `#ccd5e3` border |
| `surface_hover` | `#f5f7fb` | `(245, 247, 251)` | Gentle hover tint on cards & list rows |
| `surface_elevated` | `#ffffff` | `(255, 255, 255)` | Popovers, menus, floating toasts |
| `input_bg` | `#f7f9fc` | `(247, 249, 252)` | Subtle cool recessed input well |
| `inset` | `#dfe5f0` | `(223, 229, 240)` | Segmented tab tracks, neutral pills, inactive chips |
| `border` | `#ccd5e3` | `(204, 213, 227)` | Crisp slate hairline border |
| `border_hover` | `#a4b2c9` | `(164, 178, 201)` | Hovered/focused border |
| `text` | `#0f172a` | `(15, 23, 42)` | High-contrast slate ink |
| `text_secondary` | `#3e4c63` | `(62, 76, 99)` | Secondary labels & body copy |
| `muted` | `#64748b` | `(100, 116, 139)` | Captions, dates, muted helpers |
| `accent` | `#4f5bd5` | `(79, 91, 213)` | High-contrast Linear Indigo for light surfaces |
| `accent_hover` | `#3f4bc4` | `(63, 75, 196)` | Accent hover state |
| `ok` / `warn` / `err` / `info` | `#15803d` / `#b45309` / `#dc2626` / `#0369a1` | — | High-contrast semantic light tokens |

---

## 3. Typography & Hierarchy

- **UI Sans**: Native Windows `Segoe UI` Regular (`font_regular`) & `Segoe UI Semibold` (`font_semibold`) with full CJK, Symbol, and Emoji fallback chain.
- **Monospace / Tabular Data**: `Cascadia Mono` / `Consolas` (`font_mono`) for KPI numbers, dates, item `#ID`, model slugs, costs, and tabular counters (`100 / 2,410`).
- **Scale**:
  - Page Title: `24px` Semibold
  - Section / Card Title: `15px` Semibold
  - Card Headline / Primary Content: `13px` Semibold
  - Body / Form Labels: `12.5px` Regular
  - Pills, Badges, Metadata: `11px` Mono / Regular
  - KPI Figures: `24px` Mono

---

## 4. Spacing, Radii & Elevation

- **Spacing Rhythm**: Strictly `4px` base unit (`4, 8, 12, 16, 20, 24`).
- **Border Radius**:
  - Chips / Badges / Progress bars: `4px`–`6px`
  - Inputs / Buttons / Nav items / Thumbnails: `8px`
  - Section Cards / List Cards / KPI Tiles: `12px`
  - Windows / Modals: `14px`
- **Elevation**:
  - **Dark**: Stepped luminance (`sidebar` < `bg` < `surface` < `surface_hover` < `surface_elevated`) + `1px` hairline + subtle `1px` top-edge white rim (`alpha 16–28`) on cards and buttons.
  - **Light**: Recessed cool canvas (`#edf1f7`) + crisp white surface (`#ffffff`) + `#ccd5e3` hairline + soft drop shadow (`offset [0, 2]`, `blur 10`, `rgba(15, 23, 42, 16)`).

---

## 5. Key Component Patterns

1. **Sidebar Navigation**: `240px` expanded / `64px` icon rail. Active item uses a `2.5px` left Linear Indigo indicator bar + elevated surface pill + hairline border.
2. **Segmented Control (`segmented_strip`)**: Recessed `inset` bar (`radius 9`, `padding 3`) housing interactive tabs. Active segment elevates to `surface` with crisp border and optional tabular count badge. Used for:
   - **Bookmarks Quick-View Strip**: `Semua` | `Perlu Cek` | `Curiga Hoaks` | `Gagal` | `Diarsipkan`
   - **Settings Sub-Tabs**: `Umum` | `AI & Model` | `MediaVault & Triage` | `Integrasi`
3. **Bookmark List Cards**: Scannable 2-column layout — left metadata line + 2-line semibold summary + `#tags` & date footer; right **52×52 rounded local image thumbnail** when available.
4. **Seamless Infinite Load-More**: Replaces manual `Sebelumnya` / `Berikutnya` pagination. Auto-loads `+100` items as the user scrolls within `180px` of the list bottom, paired with a quiet tabular footer (`100 / 2,410`) and fallback `"Muat 100 lagi"` button.
5. **Primary CTA**: Linear Indigo solid fill (`#5e6ad2` dark / `#4f5bd5` light) with crisp white ink and subtle `1px` top specular highlight.
