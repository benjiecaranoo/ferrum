/// Shared Ferrum edge rim border color (`DWMWA_BORDER_COLOR`, `0x00BBGGRR`)
/// synced with `%APPDATA%\winrust-taskbar\settings.txt` (`rim=...`).
pub fn dwm_border_color() -> u32 {
    let preset = std::env::var("APPDATA")
        .ok()
        .and_then(|app| {
            std::fs::read_to_string(
                std::path::PathBuf::from(app)
                    .join("winrust-taskbar")
                    .join("settings.txt"),
            )
            .ok()
        })
        .and_then(|txt| {
            txt.lines().find_map(|l| {
                l.trim()
                    .strip_prefix("rim=")
                    .map(|v| v.trim().to_ascii_lowercase())
            })
        })
        .unwrap_or_else(|| "rust".to_string());
    match preset.as_str() {
        "ice" => 0x007E6858,     // rgb(88, 104, 126)
        "gold" => 0x00347EA8,    // rgb(168, 126, 52)
        "emerald" => 0x005C882E, // rgb(46, 136, 92)
        _ => 0x003058A8,         // rgb(168, 88, 48) Forged Rust
    }
}
