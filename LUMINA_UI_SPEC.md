# Lumina 11 UI Specification — Win32 Rust Shell

## 0. Global Design Tokens (`lumina-11-obsidian-glass`)
- **Glass Base:** `rgba(18, 22, 32, 0.48)`
- **Glass Elevated:** `rgba(24, 30, 44, 0.62)`
- **Glass Hover:** `rgba(255, 255, 255, 0.08)`
- **Glass Active:** `rgba(255, 255, 255, 0.14)`
- **Blur Radius:** `28px`
- **Specular Border:** `1px solid rgba(255, 255, 255, 0.16)`
- **Top Rim Highlight:** `inset 0 1px 0 rgba(255, 255, 255, 0.28)`
- **Accent Primary:** `#60A5FA` (`rgb(96, 165, 250)`)
- **Prismatic Gradient:** `#60A5FA → #A78BFA → #38BDF8`
- **Text Primary:** `#F8FAFC`
- **Radii:** Window/Flyout `16px`, Taskbar Pill `18px`, Card `12px`, Button `10px`

## 1. Tri-Glass Floating Taskbar (`bottom: 12px`, `H: 56px`, no top bar)
- **Left Wing:** Weather + Ambient Pulse → Widgets Board
- **Center Dock:** Start Gem (`prismatic_gradient`), Search Pill (`Ctrl+K`), Task View, Running/Pinned Apps (`6px` running pill / `16px` focused pill)
- **Right Wing:** Tray Chevron, Quick Settings cluster (`Wi-Fi`, `Volume`, `Battery`), Clock & Date → Notification Center

## 2. Glass Window Chrome & Snap Layouts
- `44px` draggable titlebar, `220px` inset sidebar (`rgba(0,0,0,0.18)`), `16px` rounded corners, right-aligned `[─] [□] [×]` controls with Snap Layouts popover.

## 3. Start Menu Flyout (`580px`, `bottom: 80px`, centered)
## 4. Widgets Board (`380px`, left slide-in drawer)
## 5. Quick Settings (`340px`) & Notification Center (`360px`)
## 6. Command Search Overlay (`600px`, `Ctrl+K`, `top: 18vh`)
## 7. Glass Studio (Live Appearance Controls)
## 8. Desktop Context Menu (`220px`, `14px` radius)
