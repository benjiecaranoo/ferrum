use std::cell::RefCell;
use std::path::PathBuf;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Hover {
    None,
    Start,
    Clock,
    Desktop,
    Pin(usize),
    Task(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DragKind {
    Task,
    Pin,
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
    pub icon: HICON,
    pub monitor: usize,
}

pub struct Pin {
    pub label: String,
    pub path: String,
    pub icon: HICON,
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
    /// Indices into `AppState::tasks`, resolved after every refresh.
    pub tasks: Vec<usize>,
    pub hover: Hover,
    pub hover_last: Hover,
    pub hover_prev: Hover,
    pub anim_cur: f32,
    pub anim_prev: f32,
    pub drag: Option<Drag>,
    pub start_rect: RECT,
    pub clock_rect: RECT,
    pub desktop_rect: RECT,
    pub pin_count: usize,
    pub pin_rects: Vec<RECT>,
    pub task_rects: Vec<RECT>,
}

pub struct Preview {
    pub hwnd: HWND,
    pub thumb: isize,
    pub task: Option<usize>,
    pub bar: usize,
    pub visible: bool,
    pub hover_tick: u64,
    pub target: Hover,
}

pub struct Flyout {
    pub hwnd: HWND,
    pub visible: bool,
    pub bar: usize,
    pub month_offset: i32,
    pub dnd: bool,
}

pub struct AppState {
    pub bars: Vec<Bar>,
    pub tasks: Vec<Task>,
    pub pins: Vec<Pin>,
    pub preview: Preview,
    pub flyout: Flyout,
    pub dir: PathBuf,
    pub tick: u64,
}

thread_local! {
    static STATE: RefCell<AppState> = RefCell::new(AppState {
        bars: Vec::new(),
        tasks: Vec::new(),
        pins: Vec::new(),
        preview: Preview {
            hwnd: std::ptr::null_mut(),
            thumb: 0,
            task: None,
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
            dnd: false,
        },
        dir: PathBuf::new(),
        tick: 0,
    });
}

/// Run `f` with mutable access to the shared application state.
pub fn with_state<R>(f: impl FnOnce(&mut AppState) -> R) -> R {
    STATE.with(|s| f(&mut s.borrow_mut()))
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
                let icon = unsafe { exe_icon_from_path(&path) };
                self.pins.push(Pin {
                    label: label.trim().to_string(),
                    path,
                    icon,
                });
            }
        }

        if let Ok(text) = std::fs::read_to_string(self.settings_path()) {
            for line in text.lines() {
                if let Some(v) = line.trim().strip_prefix("dnd=") {
                    self.flyout.dnd = v.trim() == "1";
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
        let _ = std::fs::write(
            self.settings_path(),
            format!("dnd={}
", if self.flyout.dnd { 1 } else { 0 }),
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
                let pin = self.pins.remove(idx);
                if !pin.icon.is_null() {
                    unsafe { DestroyIcon(pin.icon) };
                }
            }
            None => {
                let label = self
                    .tasks
                    .get(task_index)
                    .map(|t| t.title.clone())
                    .unwrap_or_default();
                let icon = unsafe { exe_icon_from_path(&path) };
                self.pins.push(Pin { label, path, icon });
            }
        }
        self.save_pins();
    }

    /// Rebuild the window list, keeping the user's task order intact.
    pub fn refresh_tasks(&mut self) {
        let me: Vec<HWND> = self.bars.iter().map(|b| b.hwnd).collect();
        let wanted = unsafe { collect_windows(&me) };

        // Keep surviving windows first, in their existing order.
        let mut next: Vec<Task> = Vec::new();
        let old = std::mem::take(&mut self.tasks);
        for task in old {
            if !wanted.contains(&task.hwnd) {
                if !task.icon.is_null() {
                    unsafe { DestroyIcon(task.icon) };
                }
                continue;
            }
            let title = unsafe { window_title(task.hwnd) };
            next.push(Task {
                hwnd: task.hwnd,
                title: if title.is_empty() { task.title } else { title },
                icon: task.icon,
                monitor: task.monitor,
            });
        }
        for hwnd in wanted {
            if next.iter().any(|t| t.hwnd == hwnd) {
                continue;
            }
            let title = unsafe { window_title(hwnd) };
            if title.trim().is_empty() {
                continue;
            }
            let icon = unsafe { window_icon(hwnd) };
            next.push(Task {
                hwnd,
                title,
                icon,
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
    }

    fn monitor_of(&self, hwnd: HWND) -> usize {
        let mut rect: RECT = unsafe { std::mem::zeroed() };
        unsafe {
            GetWindowRect(hwnd, &mut rect);
        }
        let cx = (rect.left + rect.right) / 2;
        let cy = (rect.top + rect.bottom) / 2;
        for bar in &self.bars {
            let r = bar.rc_work;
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
