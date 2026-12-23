# RS.Archive Brand Guidelines v1.0

## Quick Reference
- **Primary Color:** `#C2410C` (Light) / `#FB923C` (Dark) — Rust Signal Orange (aligned with Arke)
- **Secondary Neutral Ramp:** Fluent Graphite (`#F3F3F3` / `#FBFBFB` Light, `#101012` / `#18191B` Dark, `#1C1C1C` / `#272727` Soft Gray)
- **Primary Font:** `'Segoe UI Variable Text', 'Segoe UI', system-ui, sans-serif`
- **Monospace Font:** `'Cascadia Mono', 'Cascadia Code', Consolas, monospace`
- **Voice:** Direct, exact, calm, ad-free

## 1. Color Palette

### Primary Signal Colors
| Name | Light Hex | Dark Hex | Usage |
|------|-----------|----------|-------|
| Rust Signal | `#C2410C` | `#FB923C` | Primary actions (Extract, Create Archive), progress bars, active row selection |
| On Signal | `#FFFFFF` | `#1A0F0A` | Text/icons inside primary filled controls |
| Signal Line | `#C2410C` | `#FB923C` | Keyboard cursor outline, focused input borders |

### Semantic Status Colors
| Name | Light Hex | Dark Hex | Usage |
|------|-----------|----------|-------|
| Danger | `#C4314B` | `#F07A8C` | Destructive actions, checksum or path errors |
| Danger Surface | `#FDE7E9` | `#331E20` | Error banner background (text remains neutral primary) |
| Synced / Verified | `#107C10` | `#6CCB5F` | Archive test pass, verified checksum, encrypted shield |
| Changed / Encrypted | `#875000` | `#F2C661` | Password-locked archive indicator |

### Neutral Surfaces & Ink
| Role | Light | Dark (Near-Black) | Soft Gray (Classic Dark) |
|------|-------|-------------------|--------------------------|
| Frame / Ground | `#F3F3F3` | `#101012` | `#1C1C1C` |
| Paper / Sheet | `#FBFBFB` | `#18191B` | `#272727` |
| Overlay / Dialog | `#FFFFFF` | `#222326` | `#353535` |
| Primary Ink | `#1B1B1B` | `#CDD0D5` | `#F3F3F3` |
| Hairline (`line`) | `rgba(27,27,27,0.10)` | `rgba(205,208,213,0.08)` | `rgba(243,243,243,0.09)` |
| Strong Line | `rgba(27,27,27,0.22)` | `rgba(205,208,213,0.16)` | `rgba(243,243,243,0.20)` |

## 2. Typography
- Tabular numerals (`font-variant-numeric: tabular-nums`) are mandatory on all file sizes, packed sizes, compression ratios, speeds (MB/s), and elapsed timers.
- Sentence case everywhere. No tracked-out uppercase section headers, no exclamation marks in UI copy, no ellipses except on commands that open a dialog before acting (`Extract to…`, `New archive…`).

## 3. Logo & Mark
- White `>/<` on a rounded square with an orange to crimson gradient: brackets that press the content together. A small gold gear sits in the lower right corner; at 32 px and below it is only a dot.
- Sources: `design-system/rsarchive/icon.svg` and `icon-small.svg` (32 px and below).

## 4. Voice & Tone
- **We Are:** Crisp, factual, responsive, predictable.
- **We Are Not:** Promotional, noisy, cluttered with upsells or fake telemetry.
- **Button Labels:** Verb + Object (`Extract here`, `Extract to…`, `Create archive`, `Test integrity`, `Cancel`).
- **Errors:** State exact archive/entry cause and next recovery action (`Incorrect password for secret.7z. Re-enter password or skip entry.`).
