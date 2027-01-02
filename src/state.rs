use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::icons::AppIcon;
use crate::util::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Hover {
    None,
    Start,
    Search,
    TaskView,
    Widgets,
    Chevron,
    InlineTray(usize),
    TrayApp(usize),
    Quick,
    Clock,
    Bell,
    Focus,
    Desktop,
    Entry(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DragKind {
    Entry,
}

#[derive(Clone, Copy)]
pub struct Drag {
    pub kind: DragKind,
    pub from: usize,
    pub to: usize,
}

pub struct Task {
    pub hwnd: HWND,
    pub title: String,
    pub icon: Option<Rc<AppIcon>>,
    /// Path of the owning executable, used to group windows of the same app.
    pub path: String,
    pub monitor: usize,
}

pub struct Pin {
    pub label: String,
    pub path: String,
    pub icon: Option<Rc<AppIcon>>,
}

/// One taskbar button: a pinned app, a running app, or both.
#[derive(Clone)]
pub struct AppEntry {
    pub pin: Option<usize>,
    /// Indices into `AppState::tasks`.
    pub tasks: Vec<usize>,
    pub icon: Option<Rc<AppIcon>>,
    pub focused: bool,
}

pub struct Bar {
    pub hwnd: HWND,
    pub index: usize,
    #[allow(dead_code)]
    pub monitor: HMONITOR,
    pub rc_work: RECT,
    pub dpi: u32,
    pub scale: f64,
    /// Window handles of this monitor's tasks, in the user's chosen order.
    pub task_order: Vec<HWND>,
    /// Indices into `AppState::tasks`.
    pub tasks: Vec<usize>,
    /// The buttons shown on this bar.
    pub entries: Vec<AppEntry>,
    pub hover: Hover,
    pub hover_last: Hover,
    pub hover_prev: Hover,
    pub anim_cur: f32,
    pub anim_prev: f32,
    /// Smooth per-icon Dock magnification weights (0..=1), animated each tick.
    pub entry_mag: Vec<f32>,
    /// Hovered left-wing browser slot (0..=2), or -1 when none.
    pub browser_hover: i32,
    /// Smooth Dock magnification weights for the left-wing browsers.
    pub browser_mag: [f32; 3],
    pub drag: Option<Drag>,
    pub start_rect: RECT,
    pub search_rect: RECT,
    pub taskview_rect: RECT,
    pub widgets_rect: RECT,
    pub chevron_rect: RECT,
    /// Hit rectangles of the promoted inline tray icons, left to right.
    pub inline_rects: Vec<RECT>,
    /// Hit rectangles of the live Windows 11 tray apps, left to right.
    pub tray_app_rects: Vec<RECT>,
    pub quick_rect: RECT,
    pub clock_rect: RECT,
    /// Focus timer chip in the island right wing, left of the tray icons.
    pub focus_rect: RECT,
    /// Notification bell between quick settings and the clock in the island right wing.
    pub bell_rect: RECT,
    pub desktop_rect: RECT,
    pub entry_rects: Vec<RECT>,
    /// Full bounds of this bar's monitor.
    pub rc_monitor: RECT,
    /// Where the bar rests when fully revealed.
    pub rc_shown: RECT,
    /// Auto-hide progress: 0.0 shown, 1.0 slid below the screen edge.
    pub slide: f32,
    /// Tick count when the bar should slide away, or 0 while not counting.
    pub hide_at: u64,
    /// Cached frosted-glass backdrop, refreshed every few hundred ms.
    pub backdrop: Option<Vec<u8>>,
    /// Pre-tinted copy of `backdrop` (+ tint signature) so redraws copy pixels
    /// instead of re-running the per-pixel tint/grain pass.
    pub backdrop_tinted: Option<(u32, Vec<u8>)>,
    pub backdrop_age: u32,
}

pub struct Preview {
    pub hwnd: HWND,
    /// Live DWM thumbnails, one per window card in the strip.
    pub thumbs: Vec<isize>,
    /// Task index backing each card.
    pub tasks: Vec<usize>,
    /// Card rectangles in window coordinates.
    pub cards: Vec<RECT>,
    /// Thumbnail destination rectangles in window coordinates.
    pub dests: Vec<RECT>,
    pub bar: usize,
    pub visible: bool,
    pub hover_tick: u64,
    pub target: Hover,
}

/// One notification card inside a Notification Center app group.
pub struct NotifItem {
    pub title: String,
    pub body: String,
    pub time: String,
}

/// All notifications from one application.
pub struct NotifGroup {
    pub app: String,
    pub items: Vec<NotifItem>,
}

/// Shell operation requested from the flyout, run outside the state borrow
/// because it drives UI Automation over the shell's Notification Center.
pub enum FlyoutAction {
    ClearAll,
    DismissApp(String),
    ToggleDnd,
}

/// State of the Notification Center + calendar flyout.
pub struct Flyout {
    pub hwnd: HWND,
    pub visible: bool,
    pub bar: usize,
    pub month_offset: i32,
    /// Highlighted calendar day (defaults to today on open).
    pub selected_year: i32,
    pub selected_month: u32,
    pub selected_day: u32,
    /// True when the flyout was opened from the notification bell rather
    /// than the clock/date tile, so only that taskbar tile shows active.
    pub opened_from_bell: bool,
    pub dnd: bool,
    /// Hover target: card index >= 0, negative button code, or
    /// HOVER_DISMISS_BASE + group index.
    pub hover: i32,
    pub scroll: i32,
    /// Tick count when the panel closed itself because focus moved away.
    #[allow(dead_code)]
    pub hidden_at: u64,
    /// Last notifications harvested from the shell's Notification Center.
    pub groups: Vec<NotifGroup>,
    /// True while a fresh harvest is pending.
    pub loading: bool,
    /// Set when the panel opens; main runs the harvest after the state borrow.
    pub refresh: bool,
    /// Shell action waiting to run after the state borrow.
    pub action: Option<FlyoutAction>,
    /// True once the first harvest finished (success or failure).
    pub harvested: bool,
}

/// One shortcut discovered in the Start Menu Programs folders.
pub struct StartApp {
    pub name: String,
    /// Lowercased name, used for sorting and search.
    pub key: String,
    pub path: String,
    pub icon: Option<Rc<AppIcon>>,
    pub icon_tried: bool,
}

/// State of the Quick Settings popup.
pub struct Quick {
    pub hwnd: HWND,
    pub visible: bool,
    pub bar: usize,
    /// Hover target: 0..2 tile index, or a quick.rs HOVER_* code.
    pub hover: i32,
    /// Active slider drag: 0 none, 1 brightness, 2 volume.
    pub drag: i32,
    #[allow(dead_code)]
    pub hidden_at: u64,
    pub wifi_available: bool,
    pub wifi_on: bool,
    pub audio_ok: bool,
    pub volume: f32,
    pub muted: bool,
    pub brightness_ok: bool,
    /// Display brightness as a 0..=1 fraction.
    pub brightness: f32,
    pub bright_min: u32,
    pub bright_max: u32,
    /// Battery percentage, or -1 when there is no battery or it is unknown.
    pub battery_percent: i32,
    pub battery_charging: bool,
}

/// One actionable row in the jump list popup.
pub struct JumpRow {
    /// 0 recent documents, 1 open windows, 2 tasks.
    pub section: u8,
    pub label: String,
    pub icon: Option<Rc<AppIcon>>,
    pub kind: JumpKind,
}

#[derive(Clone)]
pub enum JumpKind {
    Recent(String),
    Window(HWND),
    NewWindow,
    PinToggle,
    Explore,
    CloseOne(usize),
    CloseAll,
}

/// State of the jump list popup (right-click on an app button).
pub struct Jump {
    pub hwnd: HWND,
    pub visible: bool,
    pub bar: usize,
    /// Hovered row index, or -1.
    pub hover: i32,
    pub title: String,
    pub icon: Option<Rc<AppIcon>>,
    pub exe: String,
    pub pin_index: Option<usize>,
    pub pin_task: Option<usize>,
    pub hwnds: Vec<HWND>,
    pub rows: Vec<JumpRow>,
}

/// One icon in the hidden-icons (tray overflow) flyout.
pub struct TrayItem {
    pub name: String,
    pub icon: Option<Rc<AppIcon>>,
}

/// One live Windows 11 tray app surfaced inline on the Ferrum tray.
#[derive(Clone)]
pub struct TrayApp {
    pub name: String,
    pub exe: String,
    pub icon: Option<Rc<AppIcon>>,
}

/// State of the hidden-icons flyout that replaces the shell's tray overflow.
pub struct TrayFlyout {
    pub hwnd: HWND,
    pub visible: bool,
    pub bar: usize,
    /// Hovered icon index, or -1.
    pub hover: i32,
    pub items: Vec<TrayItem>,
    pub cols: usize,
    pub rows: usize,
}

/// One window card in the Task View overlay.
#[derive(Clone, Copy)]
pub struct TaskViewCard {
    pub hwnd: HWND,
    /// Card bounds in overlay client coordinates.
    pub rect: RECT,
    /// Area of the card filled by the DWM thumbnail.
    pub thumb: RECT,
}

/// State of the full-screen Task View window switcher.
pub struct TaskView {
    pub hwnd: HWND,
    pub visible: bool,
    pub bar: usize,
    pub scale: f64,
    pub width: i32,
    pub height: i32,
    /// Column count of the current grid, used for arrow-key navigation.
    pub cols: usize,
    pub cards: Vec<TaskViewCard>,
    /// DWM thumbnail handles, parallel to `cards` (0 when registration failed).
    pub thumbs: Vec<isize>,
    /// Window handles currently shown, to notice the task list changing.
    pub hwnds: Vec<HWND>,
    pub hover: i32,
    pub close_hover: bool,
    pub selected: i32,
    /// Tick at which the overlay opened, so focus loss can be checked after a
    /// short settling grace period.
    pub shown_tick: u64,
    /// Last foreground window that was not one of our own surfaces; focus
    /// returns to it when the overlay is dismissed with Esc or a click.
    pub return_to: HWND,
    /// Blurred, tinted screen capture behind the overlay.
    pub backdrop: Option<Vec<u8>>,
}

/// State of the search popup.
pub struct SearchPanel {
    pub hwnd: HWND,
    pub visible: bool,
    pub bar: usize,
    pub query: String,
    /// Hovered row index, or -1.
    pub hover: i32,
    /// Keyboard-selected row index.
    pub selected: i32,
    pub scroll: i32,
    /// Tick count when the panel closed itself because focus moved away.
    #[allow(dead_code)]
    pub hidden_at: u64,
    /// Files matching the current query, refreshed whenever it changes.
    pub files: Vec<(String, String)>,
}

/// State of the Widgets board panel.
pub struct WidgetsPanel {
    pub hwnd: HWND,
    pub visible: bool,
    pub bar: usize,
    pub scale: f64,
    pub scroll: i32,
    /// Tick count when the board closed itself because focus moved away.
    #[allow(dead_code)]
    pub hidden_at: u64,
    /// Last sampled CPU load, 0..=100.
    pub cpu: u32,
    /// True once a baseline sample exists, so the first delta is meaningful.
    pub cpu_ready: bool,
    pub prev_idle: u64,
    pub prev_kernel: u64,
    pub prev_user: u64,
    pub mem_total: u64,
    pub mem_used: u64,
    pub uptime: u64,
    /// Battery percentage, or -1 when there is no battery.
    pub battery: i32,
    pub charging: bool,
    pub disk_total: u64,
    pub disk_free: u64,
    /// 0 offline, 1 wired, 2 Wi-Fi.
    pub net_kind: u8,
    pub net_name: String,
    pub net_ip: String,
}

/// State of the Start menu popup.
pub struct StartMenu {
    pub hwnd: HWND,
    pub visible: bool,
    pub bar: usize,
    pub apps: Vec<StartApp>,
    pub loaded: bool,
    pub query: String,
    /// True while the alphabetical list is shown instead of the grid.
    pub all_apps: bool,
    pub scroll: i32,
    /// Hover target: >= 0 item slot in the current view, or a HOVER_* code.
    pub hover: i32,
    /// Tick count when the menu closed itself because focus moved away.
    /// A Start click right after that must not immediately reopen it.
    #[allow(dead_code)]
    pub hidden_at: u64,
    pub user: String,
}

pub struct AppState {
    pub bars: Vec<Bar>,
    pub tasks: Vec<Task>,
    pub pins: Vec<Pin>,
    pub preview: Preview,
    pub flyout: Flyout,
    pub start: StartMenu,
    pub search: SearchPanel,
    pub widgets: WidgetsPanel,
    pub menubar: crate::menubar::MenuBarState,
    pub quick: Quick,
    pub jump: Jump,
    pub tray: TrayFlyout,
    pub taskview: TaskView,
    /// Window Task View asked to focus; handled after the state borrow ends.
    pub taskview_activate: Option<HWND>,
    /// Bar index whose chevron asked to open the tray flyout; handled after
    /// the state borrow ends because it talks to the shell through UIA.
    pub tray_toggle: Option<usize>,
    /// Live inline tray icons the shell shows on its own tray (promoted in
    /// Settings > Personalization > Taskbar > Other system tray icons).
    pub inline_tray: Vec<TrayItem>,
    /// Inline icon click waiting to be forwarded to the shell after the state
    /// borrow ends: tooltip name plus slot.
    pub inline_tray_invoke: Option<(String, usize)>,
    /// Live Windows 11 tray apps running alongside the shell.
    pub tray_apps: Vec<TrayApp>,
    /// Executable of a clicked tray app waiting to be focused/launched after
    /// the state borrow ends.
    pub tray_app_open: Option<String>,
    pub dir: PathBuf,
    pub tick: u64,
    /// True while an 802.11 adapter is up, so the tray shows the Wi-Fi glyph
    /// instead of the wired Ethernet one.
    pub wifi: bool,
    /// Auto-hide: the bar slides below the screen unless the pointer is on
    /// it or resting on the bottom edge of its monitor.
    pub autohide: bool,
    /// Windows 11 taskbar alignment: false = Center (default), true = Left.
    pub align_left: bool,
    /// Windows 11 taskbar alignment: true = Right (Settings ▸ Taskbar ▸
    /// Taskbar items offers Left / Center / Right).
    pub align_right: bool,
    /// Search appearance: 0 = Icon only, 1 = Search box pill, 2 = Hidden.
    pub search_mode: u8,
    /// Show the Task View button on the taskbar.
    pub show_taskview: bool,
    /// Show the Widgets button (far left when centered, like Windows 11).
    pub show_widgets: bool,
    /// macOS-style centered floating glass dock capsule (false = full-width Win11 bar).
    pub dock_mode: bool,
    /// Ferrum Triple-Island floating glass bar (overrides dock_mode when true).
    pub island_mode: bool,
    pub menubar_mode: bool,
    /// Bitmask of the bar-anchored panels that were open on the last tick, so
    /// the bar repaints its active-button highlights when one opens or closes.
    pub panel_mask: u32,
}

thread_local! {
    static STATE: RefCell<AppState> = RefCell::new(AppState {
        bars: Vec::new(),
        tasks: Vec::new(),
        pins: Vec::new(),
        preview: Preview {
            hwnd: std::ptr::null_mut(),
            thumbs: Vec::new(),
            tasks: Vec::new(),
            cards: Vec::new(),
            dests: Vec::new(),
            bar: 0,
            visible: false,
            hover_tick: 0,
            target: Hover::None,
        },
        flyout: Flyout {
            hwnd: std::ptr::null_mut(),
            visible: false,
            bar: 0,
            month_offset: 0,
            selected_year: 0,
            selected_month: 0,
            selected_day: 0,
            opened_from_bell: false,
            dnd: false,
            hover: -1,
            scroll: 0,
            hidden_at: 0,
            groups: Vec::new(),
            loading: false,
            refresh: false,
            action: None,
            harvested: false,
        },
        start: StartMenu {
            hwnd: std::ptr::null_mut(),
            visible: false,
            bar: 0,
            apps: Vec::new(),
            loaded: false,
            query: String::new(),
            all_apps: false,
            scroll: 0,
            hover: -1,
            hidden_at: 0,
            user: String::new(),
        },
        search: SearchPanel {
            hwnd: std::ptr::null_mut(),
            visible: false,
            bar: 0,
            query: String::new(),
            hover: -1,
            selected: 0,
            scroll: 0,
            hidden_at: 0,
            files: Vec::new(),
        },
        widgets: WidgetsPanel {
            hwnd: std::ptr::null_mut(),
            visible: false,
            bar: 0,
            scale: 1.0,
            scroll: 0,
            hidden_at: 0,
            cpu: 0,
            cpu_ready: false,
            prev_idle: 0,
            prev_kernel: 0,
            prev_user: 0,
            mem_total: 0,
            mem_used: 0,
            uptime: 0,
            battery: -1,
            charging: false,
            disk_total: 0,
            disk_free: 0,
            net_kind: 0,
            net_name: String::new(),
            net_ip: String::new(),
        },
        quick: Quick {
            hwnd: std::ptr::null_mut(),
            visible: false,
            bar: 0,
            hover: -1,
            drag: 0,
            hidden_at: 0,
            wifi_available: false,
            wifi_on: false,
            audio_ok: false,
            volume: 0.5,
            muted: false,
            brightness_ok: false,
            brightness: 0.5,
            bright_min: 0,
            bright_max: 0,
            battery_percent: -1,
            battery_charging: false,
        },
        jump: Jump {
            hwnd: std::ptr::null_mut(),
            visible: false,
            bar: 0,
            hover: -1,
            title: String::new(),
            icon: None,
            exe: String::new(),
            pin_index: None,
            pin_task: None,
            hwnds: Vec::new(),
            rows: Vec::new(),
        },
        tray: TrayFlyout {
            hwnd: std::ptr::null_mut(),
            visible: false,
            bar: 0,
            hover: -1,
            items: Vec::new(),
            cols: 0,
            rows: 0,
        },
        taskview: TaskView {
            hwnd: std::ptr::null_mut(),
            visible: false,
            bar: 0,
            scale: 1.0,
            width: 0,
            height: 0,
            cols: 1,
            cards: Vec::new(),
            thumbs: Vec::new(),
            hwnds: Vec::new(),
            hover: -1,
            close_hover: false,
            selected: -1,
            shown_tick: 0,
            return_to: std::ptr::null_mut(),
            backdrop: None,
        },
        menubar: crate::menubar::MenuBarState {
            hwnd: std::ptr::null_mut(),
            visible: false,
            hover: 0,
            active_app: String::new(),
            x: 0,
            y: 0,
            w: 1920,
            h: crate::menubar::BAR_H,
            backdrop: None,
            backdrop_age: 0,
        },
        taskview_activate: None,
        tray_toggle: None,
        inline_tray: Vec::new(),
        inline_tray_invoke: None,
        tray_apps: Vec::new(),
        tray_app_open: None,
        dir: PathBuf::new(),
        tick: 0,
        wifi: false,
        autohide: false,
        align_left: false,
        align_right: false,
        search_mode: 0,
        show_taskview: false,
        show_widgets: false,
        dock_mode: true,
        island_mode: true,
        menubar_mode: false,
        panel_mask: 0,
    });
}

/// Run `f` with mutable access to the shared application state.
pub fn with_state<R>(f: impl FnOnce(&mut AppState) -> R) -> R {
    STATE.with(|s| f(&mut s.borrow_mut()))
}

/// Like `with_state`, but returns `None` when the state is already borrowed.
/// Window messages that Windows delivers synchronously while a handler is
/// running (such as WM_ACTIVATE from ShowWindow) use this to avoid re-entry.
pub fn try_with_state<R>(f: impl FnOnce(&mut AppState) -> R) -> Option<R> {
    STATE.with(|s| match s.try_borrow_mut() {
        Ok(mut guard) => Some(f(&mut guard)),
        Err(_) => None,
    })
}

impl AppState {
    pub fn config_dir() -> PathBuf {
        let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".to_string());
        PathBuf::from(base).join("winrust-taskbar")
    }

    pub fn pins_path(&self) -> PathBuf {
        self.dir.join("pins.txt")
    }

    pub fn settings_path(&self) -> PathBuf {
        self.dir.join("settings.txt")
    }

    pub fn load_config(&mut self) {
        self.dir = AppState::config_dir();
        let _ = std::fs::create_dir_all(&self.dir);

        if let Ok(text) = std::fs::read_to_string(self.pins_path()) {
            for line in text.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let Some((label, path)) = line.split_once('|') else {
                    continue;
                };
                let path = path.trim().to_string();
                if path.is_empty() {
                    continue;
                }
                let icon = AppIcon::for_exe(&path).or_else(|| AppIcon::for_shell_path(&path));
                self.pins.push(Pin {
                    label: label.trim().to_string(),
                    path,
                    icon,
                });
            }
        }

        self.reload_settings();
    }

    pub fn reload_settings(&mut self) {
        if let Ok(text) = std::fs::read_to_string(self.settings_path()) {
            for line in text.lines() {
                let line = line.trim();
                if let Some(v) = line.strip_prefix("dnd=") {
                    self.flyout.dnd = v.trim() == "1";
                }
                if let Some(v) = line.strip_prefix("autohide=") {
                    self.autohide = v.trim() == "1";
                }
                if let Some(v) = line.strip_prefix("align=") {
                    let v = v.trim();
                    self.align_left = v.eq_ignore_ascii_case("left");
                    self.align_right = v.eq_ignore_ascii_case("right");
                }
                if let Some(v) = line.strip_prefix("search=") {
                    self.search_mode = match v.trim() {
                        "icon" => 0,
                        "hide" => 2,
                        _ => 1,
                    };
                }
                if let Some(v) = line.strip_prefix("taskview=") {
                    self.show_taskview = v.trim() != "0";
                }
                if let Some(v) = line.strip_prefix("widgets=") {
                    self.show_widgets = v.trim() != "0";
                }
                if let Some(v) = line.strip_prefix("dock=") {
                    self.dock_mode = v.trim() != "0";
                }
                if let Some(v) = line.strip_prefix("island=") {
                    self.island_mode = v.trim() != "0";
                }
                if let Some(v) = line.strip_prefix("menubar=") {
                    self.menubar_mode = v.trim() == "1";
                }
            }
        }
    }

    pub fn save_pins(&self) {
        let mut text = String::new();
        for pin in &self.pins {
            text.push_str(&format!("{}|{}
", pin.label, pin.path));
        }
        let _ = std::fs::write(self.pins_path(), text);
    }

    pub fn save_settings(&self) {
        let search = match self.search_mode {
            0 => "icon",
            2 => "hide",
            _ => "box",
        };
        let rim = std::fs::read_to_string(self.settings_path())
            .ok()
            .and_then(|t| {
                t.lines()
                    .find_map(|l| l.trim().strip_prefix("rim=").map(|v| v.trim().to_ascii_lowercase()))
            })
            .unwrap_or_else(|| "rust".to_string());
        let _ = std::fs::write(
            self.settings_path(),
            format!(
                "dnd={}\nautohide={}\nalign={}\nsearch={}\ntaskview={}\nwidgets={}\ndock={}\nisland={}\nmenubar={}\nrim={}\n",
                if self.flyout.dnd { 1 } else { 0 },
                if self.autohide { 1 } else { 0 },
                if self.align_left {
                    "left"
                } else if self.align_right {
                    "right"
                } else {
                    "center"
                },
                search,
                if self.show_taskview { 1 } else { 0 },
                if self.show_widgets { 1 } else { 0 },
                if self.dock_mode { 1 } else { 0 },
                if self.island_mode { 1 } else { 0 },
                if self.menubar_mode { 1 } else { 0 },
                rim,
            ),
        );
    }

    /// Pin or unpin the executable behind a running task.
    pub fn toggle_pin(&mut self, task_index: usize) {
        let Some(hwnd) = self.tasks.get(task_index).map(|t| t.hwnd) else {
            return;
        };
        let path = unsafe { exe_path(hwnd) };
        if path.is_empty() {
            return;
        }
        match self
            .pins
            .iter()
            .position(|p| p.path.eq_ignore_ascii_case(&path))
        {
            Some(idx) => {
                self.pins.remove(idx);
            }
            None => {
                let label = self
                    .tasks
                    .get(task_index)
                    .map(|t| t.title.clone())
                    .unwrap_or_default();
                let icon = AppIcon::for_exe(&path).or_else(|| AppIcon::for_shell_path(&path));
                self.pins.push(Pin { label, path, icon });
            }
        }
        self.save_pins();
    }

    /// Rebuild the window list, keeping the user's task order intact.
    pub fn refresh_tasks(&mut self) {
        let me: Vec<HWND> = self.bars.iter().map(|b| b.hwnd).collect();
        let wanted = unsafe { collect_windows(&me) };

        let mut next: Vec<Task> = Vec::new();
        let old = std::mem::take(&mut self.tasks);
        for mut task in old {
            if !wanted.contains(&task.hwnd) {
                continue;
            }
            let title = unsafe { window_title(task.hwnd) };
            if !title.is_empty() {
                task.title = title;
            }
            next.push(task);
        }
        for hwnd in wanted {
            if next.iter().any(|t| t.hwnd == hwnd) {
                continue;
            }
            let title = unsafe { window_title(hwnd) };
            if title.trim().is_empty() {
                continue;
            }
            let path = unsafe { exe_path(hwnd) };
            let icon = AppIcon::for_exe(&path)
                .or_else(|| unsafe { AppIcon::from_window(hwnd) });
            next.push(Task {
                hwnd,
                title,
                icon,
                path,
                monitor: 0,
            });
        }

        for task in next.iter_mut() {
            task.monitor = self.monitor_of(task.hwnd);
        }
        self.tasks = next;

        // Rebuild each bar's task list, preserving custom order.
        for bar in &mut self.bars {
            let mut order: Vec<HWND> = bar
                .task_order
                .iter()
                .copied()
                .filter(|h| self.tasks.iter().any(|t| t.hwnd == *h))
                .collect();
            for task in &self.tasks {
                if task.monitor == bar.index && !order.contains(&task.hwnd) {
                    order.push(task.hwnd);
                }
            }
            bar.tasks = order
                .iter()
                .filter_map(|h| self.tasks.iter().position(|t| t.hwnd == *h))
                .collect();
            bar.task_order = order;
        }

        self.rebuild_entries();
    }

    /// Group windows by application, exactly like the Windows 11 taskbar does:
    /// one button per app, with every window of that app behind it.
    pub fn rebuild_entries(&mut self) {
        fn is_explorer_path(p: &str) -> bool {
            let l = p.to_ascii_lowercase();
            l.ends_with("\\explorer.exe")
                || l == "explorer.exe"
                || l.ends_with("\\winrust-explorer.exe")
                || l == "winrust-explorer.exe"
        }
        fn is_store_path(p: &str) -> bool {
            let l = p.to_ascii_lowercase();
            l.ends_with("\\winstore.app.exe")
                || l == "winstore.app.exe"
                || l.ends_with("\\winrust-store.exe")
                || l == "winrust-store.exe"
        }
        fn is_quick_browser_path(p: &str) -> bool {
            let l = p.to_ascii_lowercase();
            l.ends_with("\\chrome.exe")
                || l == "chrome.exe"
                || l.ends_with("\\brave.exe")
                || l == "brave.exe"
                || l.ends_with("\\msedge.exe")
                || l == "msedge.exe"
        }
        // Browsers live in the Left Wing quick-launch pill in island mode, so
        // keep them out of the center dock to avoid duplicating the icon.
        let left_wing_browsers = self.island_mode && self.show_widgets;
        fn same_app(a: &str, b: &str) -> bool {
            (is_explorer_path(a) && is_explorer_path(b))
                || (is_store_path(a) && is_store_path(b))
                || a.eq_ignore_ascii_case(b)
        }

        for bar_index in 0..self.bars.len() {
            let mut entries: Vec<AppEntry> = Vec::new();

            // Pinned apps first, in the user's pin order.
            for (pin_index, pin) in self.pins.iter().enumerate() {
                if left_wing_browsers && is_quick_browser_path(&pin.path) {
                    continue;
                }
                let tasks: Vec<usize> = self.bars[bar_index]
                    .tasks
                    .iter()
                    .copied()
                    .filter(|&t| {
                        self.tasks
                            .get(t)
                            .map(|task| same_app(&task.path, &pin.path))
                            .unwrap_or(false)
                    })
                    .collect();
                let focused = tasks.iter().any(|&t| {
                    self.tasks
                        .get(t)
                        .map(|task| unsafe { GetForegroundWindow() == task.hwnd })
                        .unwrap_or(false)
                });
                let icon = pin.icon.clone().or_else(|| {
                    tasks
                        .first()
                        .and_then(|&t| self.tasks.get(t))
                        .and_then(|task| task.icon.clone())
                });
                entries.push(AppEntry {
                    pin: Some(pin_index),
                    tasks,
                    icon,
                    focused,
                });
            }

            // Then running apps that are not pinned, grouped by executable.
            let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
            for &task_index in &self.bars[bar_index].tasks {
                let Some(task) = self.tasks.get(task_index) else {
                    continue;
                };
                let key = if task.path.is_empty() {
                    format!("hwnd:{}", task.hwnd as usize)
                } else if is_explorer_path(&task.path) {
                    "__ferrum_explorer__".to_string()
                } else if is_store_path(&task.path) {
                    "__ferrum_store__".to_string()
                } else {
                    task.path.to_lowercase()
                };
                match groups.iter_mut().find(|(k, _)| *k == key) {
                    Some((_, list)) => list.push(task_index),
                    None => groups.push((key, vec![task_index])),
                }
            }

            for (key, tasks) in groups {
                if left_wing_browsers && is_quick_browser_path(&key) {
                    continue;
                }
                let pinned = self.pins.iter().any(|p| {
                    if key == "__ferrum_explorer__" {
                        is_explorer_path(&p.path)
                    } else if key == "__ferrum_store__" {
                        is_store_path(&p.path)
                    } else {
                        p.path.to_lowercase() == key
                    }
                });
                if pinned {
                    // Already represented by the pin above.
                    continue;
                }
                let focused = tasks.iter().any(|&t| {
                    self.tasks
                        .get(t)
                        .map(|task| unsafe { GetForegroundWindow() == task.hwnd })
                        .unwrap_or(false)
                });
                let icon = tasks
                    .first()
                    .and_then(|&t| self.tasks.get(t))
                    .and_then(|task| task.icon.clone());
                entries.push(AppEntry {
                    pin: None,
                    tasks,
                    icon,
                    focused,
                });
            }

            self.bars[bar_index].entries = entries;
        }
    }

    fn monitor_of(&self, hwnd: HWND) -> usize {
        let mut rect: RECT = unsafe { std::mem::zeroed() };
        unsafe {
            GetWindowRect(hwnd, &mut rect);
        }
        let cx = (rect.left + rect.right) / 2;
        let cy = (rect.top + rect.bottom) / 2;
        for bar in &self.bars {
            let r = bar.rc_monitor;
            if cx >= r.left && cx < r.right && cy >= r.top && cy < r.bottom {
                return bar.index;
            }
        }
        0
    }

    pub fn bar_index_of(&self, hwnd: HWND) -> Option<usize> {
        self.bars.iter().position(|b| b.hwnd == hwnd)
    }
}

/// Enumerate the visible top-level windows that belong on a taskbar.
pub unsafe fn collect_windows(exclude: &[HWND]) -> Vec<HWND> {
    let mut raw: Vec<HWND> = Vec::new();
    EnumWindows(Some(enum_proc), &mut raw as *mut Vec<HWND> as LPARAM);

    let mut out = Vec::new();
    for hwnd in raw {
        if exclude.contains(&hwnd) {
            continue;
        }
        if IsWindowVisible(hwnd) == 0 {
            continue;
        }
        // UWP apps keep suspended or hidden frames around; DWM marks them as
        // cloaked and the real taskbar never shows a button for them.
        let mut cloaked: u32 = 0;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED as u32,
            &mut cloaked as *mut u32 as *mut core::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        ) == 0
            && cloaked != 0
        {
            continue;
        }
        // Desktop and shell surfaces are not taskbar apps.
        let mut class_buf = [0u16; 64];
        let class_len = GetClassNameW(hwnd, class_buf.as_mut_ptr(), class_buf.len() as i32);
        if class_len > 0 {
            let class = String::from_utf16_lossy(&class_buf[..class_len as usize]);
            if matches!(
                class.as_str(),
                "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
            ) {
                continue;
            }
        }
        if !GetWindow(hwnd, GW_OWNER).is_null() {
            continue;
        }
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TOOLWINDOW != 0 {
            continue;
        }
        if window_title(hwnd).trim().is_empty() {
            continue;
        }
        // A UWP frame with no discoverable hosted app has nothing to show.
        if exe_path(hwnd)
            .to_lowercase()
            .ends_with("\\applicationframehost.exe")
        {
            continue;
        }
        out.push(hwnd);
    }
    out
}

unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> windows_sys::core::BOOL {
    if lparam != 0 {
        let vec = lparam as *mut Vec<HWND>;
        if !vec.is_null() {
            (*vec).push(hwnd);
        }
    }
    1
}

/// All monitors with their work areas.
pub unsafe fn monitors() -> Vec<(HMONITOR, RECT)> {
    let mut out: Vec<(HMONITOR, RECT)> = Vec::new();
    EnumDisplayMonitors(
        std::ptr::null_mut(),
        std::ptr::null(),
        Some(monitor_proc),
        &mut out as *mut Vec<(HMONITOR, RECT)> as LPARAM,
    );
    out
}

unsafe extern "system" fn monitor_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> windows_sys::core::BOOL {
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(hmonitor, &mut mi) != 0 && lparam != 0 {
        let vec = lparam as *mut Vec<(HMONITOR, RECT)>;
        if !vec.is_null() {
            (*vec).push((hmonitor, mi.rcWork));
        }
    }
    1
}
