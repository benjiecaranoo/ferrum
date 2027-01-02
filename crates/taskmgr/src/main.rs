#![windows_subsystem = "windows"]
#![allow(non_snake_case)]

//! winrust-taskmgr: sleek, Windows 11 style native Win32 Task Manager in Rust.
//! Double-buffered custom theme-aware UI with live CPU, Memory, Disk, Network,
//! and GPU 3D metric cards, real hardware names in expanded Performance view,
//! Startup apps manager, Always-on-top pin, sortable columns, right-click menu,
//! search filter, and End task.

#[path = "../../explorer/src/menu.rs"]
mod menu;
#[path = "../../rim.rs"]
mod rim;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhGetFormattedCounterValue, PdhOpenQueryW, PDH_FMT_COUNTERVALUE, PDH_FMT_COUNTERVALUE_ITEM_W,
    PDH_FMT_DOUBLE,
};
use windows_sys::Win32::System::ProcessStatus::{
    K32EmptyWorkingSet, K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
};
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, EnumServicesStatusExW, OpenSCManagerW, OpenServiceW, QueryServiceConfigW,
    ENUM_SERVICE_STATUS_PROCESSW, QUERY_SERVICE_CONFIGW, SC_ENUM_PROCESS_INFO, SC_HANDLE,
    SC_MANAGER_CONNECT, SC_MANAGER_ENUMERATE_SERVICE, SERVICE_QUERY_CONFIG, SERVICE_STATE_ALL,
    SERVICE_WIN32,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyW, RegDeleteValueW, RegEnumValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE, REG_SZ,
};
use windows_sys::Win32::System::RemoteDesktop::{
    WTSConnectQuery, WTSConnectState, WTSConnected, WTSDisconnected, WTSDomainName, WTSDown,
    WTSEnumerateSessionsW, WTSFreeMemory, WTSIdle, WTSInit, WTSListen, WTSQuerySessionInformationW,
    WTSReset, WTSShadow, WTSUserName, WTS_SESSION_INFOW, WTSActive, WTS_CURRENT_SERVER_HANDLE,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, LookupAccountSidW, TokenUser, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::FileTimeToLocalFileTime;
use windows_sys::Win32::System::SystemInformation::{
    GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetPriorityClass, GetProcessAffinityMask, GetProcessHandleCount, GetProcessTimes,
    OpenProcess, OpenProcessToken, QueryFullProcessImageNameW, SetPriorityClass, SetProcessAffinityMask,
    SetProcessInformation, TerminateProcess, ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS,
    HIGH_PRIORITY_CLASS, IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE, PROCESS_QUERY_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_TERMINATE, ProcessPowerThrottling,
    REALTIME_PRIORITY_CLASS,
};
use windows_sys::Win32::System::Time::FileTimeToSystemTime;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE, VK_RETURN,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const TIMER_TICK: usize = 1;
const WM_MOUSELEAVE: u32 = 0x02A3;
const HIST_LEN: usize = 48;

const CMD_END: usize = 1;
const CMD_RESTART: usize = 2;
const CMD_OPEN_LOC: usize = 3;
const CMD_COPY_PID: usize = 4;
const CMD_COPY_NAME: usize = 5;
const CMD_SEARCH: usize = 6;
const CMD_END_TREE: usize = 7;
const CMD_SUSPEND: usize = 8;
const CMD_RESUME: usize = 9;
const CMD_NEW_TASK: usize = 10;
const CMD_REFRESH_MENU: usize = 11;
const CMD_BOOST_MENU: usize = 12;
const CMD_COPY_PATH: usize = 13;
const CMD_PRIORITY: usize = 14;
const CMD_EFF_ON: usize = 15;
const CMD_EFF_OFF: usize = 16;
const CMD_AFFINITY: usize = 17;
const CMD_PROPS: usize = 18;
const CMD_SVC_COPY_NAME: usize = 20;
const CMD_SVC_COPY_DISPLAY: usize = 21;
const CMD_SVC_COPY_PID: usize = 22;
const CMD_SVC_OPEN: usize = 23;

const HIT_NONE: i32 = -1;
const HIT_SORT: i32 = -2;
const HIT_REFRESH: i32 = -3;
const HIT_END: i32 = -4;
const HIT_FILTER: i32 = -5;
const HIT_BACK: i32 = -6;
const HIT_STARTUP_BTN: i32 = -7;
const HIT_PIN: i32 = -8;
const HIT_BOOST: i32 = -9;
const HIT_SERVICES_BTN: i32 = -10;
const HIT_USERS_BTN: i32 = -11;
const HIT_DETAILS_BTN: i32 = -12;
const HIT_TREE_BTN: i32 = -13;
const HIT_CARD_BASE: i32 = -20; // -20..-24 for CPU, MEM, DISK, NET, GPU
const HIT_COL_BASE: i32 = -30;  // -30..-37 for Name, Status, PID, CPU, Mem, User, Thr, Handles
const HIT_PROMPT_OK: i32 = -40;
const HIT_PROMPT_ADMIN: i32 = -41;
const HIT_PROMPT_CANCEL: i32 = -42;
const HIT_PRIO_BASE: i32 = -50; // -50..-55 priority rows
const HIT_PRIO_CANCEL: i32 = -56;
const HIT_AFF_BASE: i32 = -60; // -60..-123 CPU affinity core chips
const HIT_AFF_ALL: i32 = -130;
const HIT_AFF_CLEAR: i32 = -131;
const HIT_AFF_CANCEL: i32 = -132;
const HIT_AFF_APPLY: i32 = -133;
const HIT_PROPS_CLOSE: i32 = -140;
const HIT_WIN_MIN: i32 = -141;
const HIT_WIN_MAX: i32 = -142;
const HIT_WIN_CLOSE: i32 = -143;

const TITLE_H: i32 = 46;
const WIN_CLOSE_HOVER: u32 = rgb(196, 43, 28);
const ROW_H: i32 = 32;
const HDR_H: i32 = 96 + TITLE_H;
const TBL_HDR_H: i32 = 28;
const FOOTER_H: i32 = 52;

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const DISABLED_KEY: &str = "Software\\Ferrum\\DisabledRun";

#[derive(Clone, Copy)]
#[allow(dead_code)]
struct Palette {
    bg: u32,
    card: u32,
    row_alt: u32,
    row_hov: u32,
    row_sel: u32,
    border: u32,
    grid: u32,
    text: u32,
    dim: u32,
    accent: u32,
    cpu: u32,
    disk: u32,
    net: u32,
    gpu: u32,
    danger: u32,
    bar_bg: u32,
    ok: u32,
    dark: bool,
}

const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

fn blend(fg: u32, bg: u32, alpha: f32) -> u32 {
    let a = alpha.clamp(0.0, 1.0);
    let r = (((fg & 0xFF) as f32 * a) + ((bg & 0xFF) as f32 * (1.0 - a))).round() as u8;
    let g = ((((fg >> 8) & 0xFF) as f32 * a) + (((bg >> 8) & 0xFF) as f32 * (1.0 - a))).round() as u8;
    let b = ((((fg >> 16) & 0xFF) as f32 * a) + (((bg >> 16) & 0xFF) as f32 * (1.0 - a))).round() as u8;
    rgb(r, g, b)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn reg_read_string(root: *mut core::ffi::c_void, sub: &str, name: &str) -> Option<String> {
    let mut hkey = null_mut();
    if RegOpenKeyExW(root, wide(sub).as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
        return None;
    }
    let mut buf = [0u16; 512];
    let mut bytes = (buf.len() * 2) as u32;
    let mut ty = 0u32;
    let ok = RegQueryValueExW(
        hkey,
        wide(name).as_ptr(),
        null_mut(),
        &mut ty,
        buf.as_mut_ptr() as *mut u8,
        &mut bytes,
    );
    RegCloseKey(hkey);
    if ok == 0 && bytes >= 2 {
        let len = (bytes as usize / 2).min(buf.len());
        let s = String::from_utf16_lossy(&buf[..len]);
        Some(s.trim_end_matches('\0').trim().to_string())
    } else {
        None
    }
}

unsafe fn read_gpu_name() -> String {
    let base = "SYSTEM\\CurrentControlSet\\Control\\Class\\{4d36e968-e325-11ce-bfc1-08002be10318}";
    for idx in 0..8 {
        let sub = format!("{}\\{:04}", base, idx);
        if let Some(name) = reg_read_string(HKEY_LOCAL_MACHINE, &sub, "DriverDesc") {
            if !name.is_empty() && !name.to_lowercase().contains("basic display") {
                return name;
            }
        }
    }
    "GPU Adapter".to_string()
}

unsafe fn read_cpu_name() -> String {
    reg_read_string(
        HKEY_LOCAL_MACHINE,
        "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0",
        "ProcessorNameString",
    )
    .filter(|s| !s.is_empty())
    .unwrap_or_else(|| "CPU".to_string())
}

#[derive(Clone)]
struct StartupItem {
    name: String,
    command: String,
    enabled: bool,
}

unsafe fn read_reg_run(sub: &str, enabled: bool) -> Vec<StartupItem> {
    let mut out = Vec::new();
    let mut hkey = null_mut();
    if RegOpenKeyExW(HKEY_CURRENT_USER, wide(sub).as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
        return out;
    }
    let mut idx = 0u32;
    loop {
        let mut name_buf = [0u16; 256];
        let mut name_len = name_buf.len() as u32;
        let mut val_buf = [0u16; 1024];
        let mut val_bytes = (val_buf.len() * 2) as u32;
        let mut ty = 0u32;
        let rc = RegEnumValueW(
            hkey,
            idx,
            name_buf.as_mut_ptr(),
            &mut name_len,
            null_mut(),
            &mut ty,
            val_buf.as_mut_ptr() as *mut u8,
            &mut val_bytes,
        );
        if rc != 0 {
            break;
        }
        let name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
        let vlen = (val_bytes as usize / 2).min(val_buf.len());
        let command = String::from_utf16_lossy(&val_buf[..vlen])
            .trim_end_matches('\0')
            .to_string();
        if !name.is_empty() {
            out.push(StartupItem { name, command, enabled });
        }
        idx += 1;
    }
    RegCloseKey(hkey);
    out
}

unsafe fn load_startup_items() -> Vec<StartupItem> {
    let mut items = read_reg_run(RUN_KEY, true);
    items.extend(read_reg_run(DISABLED_KEY, false));
    items.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    items
}

unsafe fn toggle_startup_item(item: &StartupItem) {
    let (src_key, dst_key) = if item.enabled {
        (RUN_KEY, DISABLED_KEY)
    } else {
        (DISABLED_KEY, RUN_KEY)
    };
    let mut h_dst = null_mut();
    if RegCreateKeyW(HKEY_CURRENT_USER, wide(dst_key).as_ptr(), &mut h_dst) == 0 {
        let wval = wide(&item.command);
        let _ = RegSetValueExW(
            h_dst,
            wide(&item.name).as_ptr(),
            0,
            REG_SZ,
            wval.as_ptr() as *const u8,
            (wval.len() * 2) as u32,
        );
        RegCloseKey(h_dst);
    }
    let mut h_src = null_mut();
    if RegOpenKeyExW(HKEY_CURRENT_USER, wide(src_key).as_ptr(), 0, KEY_WRITE, &mut h_src) == 0 {
        let _ = RegDeleteValueW(h_src, wide(&item.name).as_ptr());
        RegCloseKey(h_src);
    }
}

unsafe fn is_dark_theme() -> bool {
    let mut hkey = null_mut();
    let sub = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
        return true;
    }
    let val_name = wide("AppsUseLightTheme");
    let mut data: u32 = 0;
    let mut size: u32 = 4;
    let mut ty: u32 = 0;
    let ok = RegQueryValueExW(
        hkey,
        val_name.as_ptr(),
        null_mut(),
        &mut ty,
        &mut data as *mut u32 as *mut u8,
        &mut size,
    );
    RegCloseKey(hkey);
    if ok == 0 { data == 0 } else { true }
}

fn palette_for(dark: bool) -> Palette {
    if dark {
        Palette {
            bg: rgb(18, 31, 44),
            card: rgb(30, 44, 58),
            row_alt: rgb(26, 41, 57),
            row_hov: rgb(43, 61, 83),
            row_sel: rgb(52, 71, 88),
            border: rgb(52, 70, 92),
            grid: rgb(40, 56, 76),
            text: rgb(238, 243, 250),
            dim: rgb(154, 170, 190),
            accent: rgb(96, 165, 250),
            cpu: rgb(103, 232, 249),
            disk: rgb(245, 166, 35),
            net: rgb(52, 211, 153),
            gpu: rgb(167, 139, 250),
            danger: rgb(244, 150, 160),
            bar_bg: rgb(66, 86, 112),
            ok: rgb(52, 211, 153),
            dark: true,
        }
    } else {
        Palette {
            bg: rgb(243, 243, 243),
            card: rgb(252, 252, 252),
            row_alt: rgb(247, 247, 247),
            row_hov: rgb(235, 238, 243),
            row_sel: rgb(224, 234, 248),
            border: rgb(220, 222, 226),
            grid: rgb(234, 236, 240),
            text: rgb(28, 28, 28),
            dim: rgb(100, 104, 112),
            accent: rgb(0, 103, 192),
            cpu: rgb(0, 128, 160),
            disk: rgb(202, 120, 12),
            net: rgb(16, 148, 86),
            gpu: rgb(118, 76, 200),
            danger: rgb(196, 43, 28),
            bar_bg: rgb(226, 228, 232),
            ok: rgb(16, 148, 86),
            dark: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PerfKind {
    Cpu,
    Mem,
    Disk,
    Net,
    Gpu,
}

impl PerfKind {
    fn from_idx(i: usize) -> Self {
        match i {
            0 => PerfKind::Cpu,
            1 => PerfKind::Mem,
            2 => PerfKind::Disk,
            3 => PerfKind::Net,
            _ => PerfKind::Gpu,
        }
    }
    fn idx(self) -> usize {
        match self {
            PerfKind::Cpu => 0,
            PerfKind::Mem => 1,
            PerfKind::Disk => 2,
            PerfKind::Net => 3,
            PerfKind::Gpu => 4,
        }
    }
    fn title(self) -> &'static str {
        match self {
            PerfKind::Cpu => "CPU",
            PerfKind::Mem => "Memory",
            PerfKind::Disk => "Disk I/O",
            PerfKind::Net => "Network",
            PerfKind::Gpu => "GPU 3D",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ViewMode {
    Processes,
    Perf(PerfKind),
    Startup,
    Services,
    Users,
    Details,
}

#[derive(Clone)]
struct ServiceRow {
    name: String,
    display: String,
    status: u32,
    pid: u32,
    startup: u32,
}

#[derive(Clone)]
struct UserRow {
    name: String,
    domain: String,
    session: u32,
    state: String,
    procs: usize,
    cpu_pct: f64,
    ram_mb: f64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortCol {
    Name,
    Status,
    Pid,
    Cpu,
    Ram,
    User,
    Threads,
    Handles,
}

struct ProcRow {
    pid: u32,
    ppid: u32,
    name: String,
    ram_mb: f64,
    cpu_pct: f64,
    threads: u32,
    handles: u32,
    user: String,
    status: u8,
    depth: i32,
    has_kids: bool,
}

struct PdhHandles {
    query: *mut core::ffi::c_void,
    gpu: *mut core::ffi::c_void,
    disk_pct: *mut core::ffi::c_void,
    disk_r: *mut core::ffi::c_void,
    disk_w: *mut core::ffi::c_void,
}

impl Default for PdhHandles {
    fn default() -> Self {
        Self {
            query: null_mut(),
            gpu: null_mut(),
            disk_pct: null_mut(),
            disk_r: null_mut(),
            disk_w: null_mut(),
        }
    }
}

struct AppData {
    pal: Palette,
    procs: Vec<ProcRow>,
    startup: Vec<StartupItem>,
    prev_times: HashMap<u32, u64>,
    prev_wall: u64,
    cpu_hist: VecDeque<f64>,
    mem_hist: VecDeque<f64>,
    disk_hist: VecDeque<f64>,
    net_hist: VecDeque<f64>,
    gpu_hist: VecDeque<f64>,
    cpu_name: String,
    gpu_name: String,
    nic_name: String,
    nic_link_mbps: u64,
    disk_pct: f64,
    disk_read_mbs: f64,
    disk_write_mbs: f64,
    net_mbps: f64,
    net_down_mbps: f64,
    net_up_mbps: f64,
    prev_net_in: u64,
    prev_net_out: u64,
    gpu_pct: f64,
    total_cpu: f64,
    ram_used_gb: f64,
    ram_total_gb: f64,
    ram_pct: u32,
    sort_col: SortCol,
    sort_desc: bool,
    view: ViewMode,
    always_on_top: bool,
    filter: String,
    filter_focused: bool,
    scroll: i32,
    hover: i32,
    selected_pid: u32,
    cpu_count: usize,
    uptime_secs: u64,
    boost_msg: String,
    boost_ticks: u8,
    prompt: Option<String>,
    prompt_err: String,
    suspended: HashSet<u32>,
    efficiency: HashSet<u32>,
    prio_pid: u32,
    prio_name: String,
    prio_current: u32,
    aff_open: bool,
    aff_pid: u32,
    aff_name: String,
    aff_mask: u64,
    aff_sys: u64,
    props_open: bool,
    props_pid: u32,
    props_name: String,
    props_lines: Vec<(String, String)>,
    user_cache: HashMap<u32, String>,
    services_all: Vec<ServiceRow>,
    services: Vec<ServiceRow>,
    user_rows: Vec<UserRow>,
    sel_user_session: u32,
    tree_mode: bool,
    collapsed: HashSet<u32>,
}

impl AppData {
    fn modal_open(&self) -> bool {
        self.prompt.is_some() || self.prio_pid != 0 || self.aff_open || self.props_open
    }
}

thread_local! {
    static PDH: RefCell<PdhHandles> = RefCell::new(PdhHandles::default());
    static DATA: RefCell<AppData> = RefCell::new(AppData {
        pal: palette_for(true),
        procs: Vec::new(),
        startup: Vec::new(),
        prev_times: HashMap::new(),
        prev_wall: 0,
        cpu_hist: VecDeque::from(vec![0.0; HIST_LEN]),
        mem_hist: VecDeque::from(vec![0.0; HIST_LEN]),
        disk_hist: VecDeque::from(vec![0.0; HIST_LEN]),
        net_hist: VecDeque::from(vec![0.0; HIST_LEN]),
        gpu_hist: VecDeque::from(vec![0.0; HIST_LEN]),
        cpu_name: "CPU".to_string(),
        gpu_name: "GPU Adapter".to_string(),
        nic_name: "Network Adapter".to_string(),
        nic_link_mbps: 0,
        disk_pct: 0.0,
        disk_read_mbs: 0.0,
        disk_write_mbs: 0.0,
        net_mbps: 0.0,
        net_down_mbps: 0.0,
        net_up_mbps: 0.0,
        prev_net_in: 0,
        prev_net_out: 0,
        gpu_pct: 0.0,
        total_cpu: 0.0,
        ram_used_gb: 0.0,
        ram_total_gb: 0.0,
        ram_pct: 0,
        sort_col: SortCol::Ram,
        sort_desc: true,
        view: ViewMode::Processes,
        always_on_top: false,
        filter: String::new(),
        filter_focused: false,
        scroll: 0,
        hover: HIT_NONE,
        selected_pid: 0,
        cpu_count: std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1),
        uptime_secs: 0,
        boost_msg: String::new(),
        boost_ticks: 0,
        prompt: None,
        prompt_err: String::new(),
        suspended: HashSet::new(),
        efficiency: HashSet::new(),
        prio_pid: 0,
        prio_name: String::new(),
        prio_current: 0,
        aff_open: false,
        aff_pid: 0,
        aff_name: String::new(),
        aff_mask: 0,
        aff_sys: 0,
        props_open: false,
        props_pid: 0,
        props_name: String::new(),
        props_lines: Vec::new(),
        user_cache: HashMap::new(),
        services_all: Vec::new(),
        services: Vec::new(),
        user_rows: Vec::new(),
        sel_user_session: 0,
        tree_mode: false,
        collapsed: HashSet::new(),
    });
}

fn filetime_u64(ft: &FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64
}

unsafe fn apply_theme(hwnd: HWND) {
    let dark = is_dark_theme();
    DATA.with(|d| d.borrow_mut().pal = palette_for(dark));
    let flag: i32 = if dark { 1 } else { 0 };
    let _ = DwmSetWindowAttribute(
        hwnd,
        20,
        &flag as *const i32 as *const core::ffi::c_void,
        std::mem::size_of::<i32>() as u32,
    );
    let backdrop: i32 = 4; // DWMSBT_TABBEDWINDOW (Mica Alt)
    let _ = DwmSetWindowAttribute(
        hwnd,
        38,
        &backdrop as *const i32 as *const core::ffi::c_void,
        std::mem::size_of::<i32>() as u32,
    );
    let rust_border: u32 = rim::dwm_border_color(); // synced Ferrum rim
    let _ = DwmSetWindowAttribute(
        hwnd,
        34,
        &rust_border as *const u32 as *const core::ffi::c_void,
        4,
    );
    // Navy caption bar to match the Ferrum navy client area (DWMWA_COLOR_DEFAULT resets).
    let (caption, caption_text): (u32, u32) = if dark {
        (rgb(24, 34, 46), rgb(238, 243, 250))
    } else {
        (0xFFFF_FFFF, 0xFFFF_FFFF)
    };
    let _ = DwmSetWindowAttribute(
        hwnd,
        35,
        &caption as *const u32 as *const core::ffi::c_void,
        4,
    );
    let _ = DwmSetWindowAttribute(
        hwnd,
        36,
        &caption_text as *const u32 as *const core::ffi::c_void,
        4,
    );
}

thread_local! {
    static PROC_ICONS: RefCell<HashMap<String, Option<HICON>>> = RefCell::new(HashMap::new());
    static APP_ICON: RefCell<HICON> = RefCell::new(null_mut());
}

unsafe fn proc_small_icon(name: &str, pid: u32) -> Option<HICON> {
    let key = name.to_ascii_lowercase();
    if let Some(cached) = PROC_ICONS.with(|c| c.borrow().get(&key).copied()) {
        return cached;
    }
    let mut icon = None;
    if let Some(path) = proc_image_path(pid) {
        let mut sm: HICON = null_mut();
        let n = windows_sys::Win32::UI::Shell::ExtractIconExW(
            wide(&path.to_string_lossy()).as_ptr(),
            0,
            null_mut(),
            &mut sm,
            1,
        );
        if n > 0 && !sm.is_null() {
            icon = Some(sm);
        }
    }
    PROC_ICONS.with(|c| c.borrow_mut().insert(key, icon));
    icon
}

unsafe fn read_network_totals() -> (u64, u64, String, u64) {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        FreeMibTable, GetIfTable2, MIB_IF_TABLE2,
    };
    let mut table: *mut MIB_IF_TABLE2 = null_mut();
    if GetIfTable2(&mut table) != 0 || table.is_null() {
        return (0, 0, "Network Adapter".to_string(), 0);
    }
    let count = (*table).NumEntries as usize;
    let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), count);
    let mut total_in = 0u64;
    let mut total_out = 0u64;
    let mut best_name = String::new();
    let mut best_speed = 0u64;
    for r in rows {
        if r.Type == 24 || r.OperStatus != 1 {
            continue;
        }
        total_in = total_in.saturating_add(r.InOctets);
        total_out = total_out.saturating_add(r.OutOctets);
        if r.ReceiveLinkSpeed > best_speed {
            best_speed = r.ReceiveLinkSpeed;
            let len = r.Description.iter().position(|&c| c == 0).unwrap_or(r.Description.len());
            best_name = String::from_utf16_lossy(&r.Description[..len]).trim().to_string();
        }
    }
    FreeMibTable(table as *const _);
    if best_name.is_empty() {
        best_name = "Network Adapter".to_string();
    }
    (total_in, total_out, best_name, best_speed / 1_000_000)
}

unsafe fn init_pdh() {
    let mut q: *mut core::ffi::c_void = null_mut();
    if PdhOpenQueryW(null_mut(), 0, &mut q) != 0 || q.is_null() {
        return;
    }
    let mut gpu: *mut core::ffi::c_void = null_mut();
    let mut disk_pct: *mut core::ffi::c_void = null_mut();
    let mut disk_r: *mut core::ffi::c_void = null_mut();
    let mut disk_w: *mut core::ffi::c_void = null_mut();
    let _ = PdhAddEnglishCounterW(q, wide("\\GPU Engine(*engtype_3D)\\Utilization Percentage").as_ptr(), 0, &mut gpu);
    let _ = PdhAddEnglishCounterW(q, wide("\\LogicalDisk(_Total)\\% Disk Time").as_ptr(), 0, &mut disk_pct);
    let _ = PdhAddEnglishCounterW(q, wide("\\LogicalDisk(_Total)\\Disk Read Bytes/sec").as_ptr(), 0, &mut disk_r);
    let _ = PdhAddEnglishCounterW(q, wide("\\LogicalDisk(_Total)\\Disk Write Bytes/sec").as_ptr(), 0, &mut disk_w);
    let _ = PdhCollectQueryData(q);
    PDH.with(|p| {
        *p.borrow_mut() = PdhHandles { query: q, gpu, disk_pct, disk_r, disk_w };
    });
}

unsafe fn close_pdh() {
    PDH.with(|p| {
        let mut h = p.borrow_mut();
        if !h.query.is_null() {
            let _ = PdhCloseQuery(h.query);
            *h = PdhHandles::default();
        }
    });
}

unsafe fn pdh_scalar(counter: *mut core::ffi::c_void) -> f64 {
    if counter.is_null() {
        return 0.0;
    }
    let mut val: PDH_FMT_COUNTERVALUE = std::mem::zeroed();
    if PdhGetFormattedCounterValue(counter, PDH_FMT_DOUBLE, null_mut(), &mut val) == 0 && val.CStatus == 0 {
        let v = val.Anonymous.doubleValue;
        if v.is_finite() && v >= 0.0 {
            return v;
        }
    }
    0.0
}

unsafe fn read_pdh() -> (f64, f64, f64, f64) {
    PDH.with(|p| {
        let h = p.borrow();
        if h.query.is_null() || PdhCollectQueryData(h.query) != 0 {
            return (0.0, 0.0, 0.0, 0.0);
        }
        let mut gpu = 0.0f64;
        if !h.gpu.is_null() {
            let mut buf_size = 0u32;
            let mut item_count = 0u32;
            let _ = PdhGetFormattedCounterArrayW(h.gpu, PDH_FMT_DOUBLE, &mut buf_size, &mut item_count, null_mut());
            if buf_size > 0 && buf_size <= 1024 * 1024 {
                let words = (buf_size as usize + 7) / 8;
                let mut buf = vec![0u64; words];
                let ptr = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
                if PdhGetFormattedCounterArrayW(h.gpu, PDH_FMT_DOUBLE, &mut buf_size, &mut item_count, ptr) == 0 {
                    let items = std::slice::from_raw_parts(ptr, item_count as usize);
                    for it in items {
                        if it.FmtValue.CStatus == 0 {
                            let v = it.FmtValue.Anonymous.doubleValue;
                            if v.is_finite() && v > 0.0 {
                                gpu += v;
                            }
                        }
                    }
                }
            }
        }
        let disk_pct = pdh_scalar(h.disk_pct).clamp(0.0, 100.0);
        let disk_r = pdh_scalar(h.disk_r) / (1024.0 * 1024.0);
        let disk_w = pdh_scalar(h.disk_w) / (1024.0 * 1024.0);
        (gpu.clamp(0.0, 100.0), disk_pct, disk_r, disk_w)
    })
}

unsafe fn proc_stats(pid: u32, want_handles: bool) -> (f64, u64, u32) {
    let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
    if h.is_null() {
        return (0.0, 0, 0);
    }
    let mut pmc: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
    pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let ram = if K32GetProcessMemoryInfo(h, &mut pmc, pmc.cb) != 0 {
        pmc.WorkingSetSize as f64 / (1024.0 * 1024.0)
    } else {
        0.0
    };
    let (mut c, mut e, mut k, mut u) = (
        std::mem::zeroed(),
        std::mem::zeroed(),
        std::mem::zeroed(),
        std::mem::zeroed(),
    );
    let cpu = if GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) != 0 {
        filetime_u64(&k) + filetime_u64(&u)
    } else {
        0
    };
    let handles = if want_handles {
        let mut cnt: u32 = 0;
        if GetProcessHandleCount(h, &mut cnt) != 0 { cnt } else { 0 }
    } else {
        0
    };
    CloseHandle(h);
    (ram, cpu, handles)
}

unsafe fn proc_image_path(pid: u32) -> Option<PathBuf> {
    let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
    if h.is_null() {
        return None;
    }
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
    CloseHandle(h);
    if ok != 0 && len > 0 {
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
    } else {
        None
    }
}

unsafe fn resolve_process_user(pid: u32) -> String {
    if pid == 0 { return "System Idle".to_string(); }
    if pid == 4 { return "SYSTEM".to_string(); }
    let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
    if h.is_null() { return "—".to_string(); }
    let mut tok: HANDLE = null_mut();
    if OpenProcessToken(h, TOKEN_QUERY, &mut tok) == 0 {
        CloseHandle(h);
        return "—".to_string();
    }
    CloseHandle(h);
    let mut len: u32 = 0;
    GetTokenInformation(tok, TokenUser, null_mut(), 0, &mut len);
    let mut result = "—".to_string();
    if len > 0 && (len as usize) <= 4096 {
        let mut buf = vec![0u8; len as usize];
        let ok = GetTokenInformation(tok, TokenUser, buf.as_mut_ptr() as *mut core::ffi::c_void, len, &mut len);
        if ok != 0 && (len as usize) >= std::mem::size_of::<TOKEN_USER>() {
            let tu = &*(buf.as_ptr() as *const TOKEN_USER);
            let mut name = [0u16; 256];
            let mut name_len = name.len() as u32;
            let mut dom = [0u16; 256];
            let mut dom_len = dom.len() as u32;
            let mut sid_type: i32 = 0;
            if LookupAccountSidW(
                null_mut(), tu.User.Sid,
                name.as_mut_ptr(), &mut name_len,
                dom.as_mut_ptr(), &mut dom_len,
                &mut sid_type,
            ) != 0 && name_len > 0 {
                result = String::from_utf16_lossy(&name[..name_len as usize]);
            }
        }
    }
    CloseHandle(tok);
    result
}

fn pwstr_to_string(p: *const u16) -> String {
    if p.is_null() { return String::new(); }
    let mut len = 0usize;
    unsafe {
        while len < 512 && *p.add(len) != 0 { len += 1; }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
    }
}

unsafe fn query_service_startup(scm: SC_HANDLE, name: &str) -> u32 {
    let wname = wide(name);
    let svc = OpenServiceW(scm, wname.as_ptr(), SERVICE_QUERY_CONFIG);
    if svc.is_null() { return 3; }
    let mut needed: u32 = 0;
    QueryServiceConfigW(svc, null_mut(), 0, &mut needed);
    let mut result = 3u32;
    if needed > 0 {
        let mut buf = vec![0u64; ((needed as usize + 7) / 8) + 1];
        let cfg = buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW;
        if QueryServiceConfigW(svc, cfg, (buf.len() * 8) as u32, &mut needed) != 0 {
            result = (*cfg).dwStartType;
        }
    }
    CloseServiceHandle(svc);
    result
}

unsafe fn service_status_map() -> HashMap<String, (u32, u32)> {
    let mut map = HashMap::new();
    let scm = OpenSCManagerW(null_mut(), null_mut(), SC_MANAGER_CONNECT | SC_MANAGER_ENUMERATE_SERVICE);
    if scm.is_null() { return map; }
    let mut needed: u32 = 0;
    let mut count: u32 = 0;
    let mut resume: u32 = 0;
    let _ = EnumServicesStatusExW(scm, SC_ENUM_PROCESS_INFO, SERVICE_WIN32, SERVICE_STATE_ALL, null_mut(), 0, &mut needed, &mut count, &mut resume, null_mut());
    if needed > 0 {
        let mut buf = vec![0u64; (needed as usize + 7) / 8 + 1];
        resume = 0;
        loop {
            let mut local_needed: u32 = 0;
            let mut local_count: u32 = 0;
            let ok = EnumServicesStatusExW(
                scm, SC_ENUM_PROCESS_INFO, SERVICE_WIN32, SERVICE_STATE_ALL,
                buf.as_mut_ptr() as *mut u8, (buf.len() * 8) as u32,
                &mut local_needed, &mut local_count, &mut resume, null_mut(),
            );
            let items = std::slice::from_raw_parts(buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW, local_count as usize);
            for it in items {
                let name = pwstr_to_string(it.lpServiceName);
                map.insert(name, (it.ServiceStatusProcess.dwCurrentState, it.ServiceStatusProcess.dwProcessId));
            }
            if ok != 0 || GetLastError() != ERROR_MORE_DATA || local_count == 0 { break; }
        }
    }
    CloseServiceHandle(scm);
    map
}

unsafe fn load_services_full() -> Vec<ServiceRow> {
    let mut rows = Vec::new();
    let scm = OpenSCManagerW(null_mut(), null_mut(), SC_MANAGER_CONNECT | SC_MANAGER_ENUMERATE_SERVICE);
    if scm.is_null() { return rows; }
    let mut needed: u32 = 0;
    let mut count: u32 = 0;
    let mut resume: u32 = 0;
    let _ = EnumServicesStatusExW(scm, SC_ENUM_PROCESS_INFO, SERVICE_WIN32, SERVICE_STATE_ALL, null_mut(), 0, &mut needed, &mut count, &mut resume, null_mut());
    if needed > 0 {
        let mut buf = vec![0u64; (needed as usize + 7) / 8 + 1];
        resume = 0;
        loop {
            let mut local_needed: u32 = 0;
            let mut local_count: u32 = 0;
            let ok = EnumServicesStatusExW(
                scm, SC_ENUM_PROCESS_INFO, SERVICE_WIN32, SERVICE_STATE_ALL,
                buf.as_mut_ptr() as *mut u8, (buf.len() * 8) as u32,
                &mut local_needed, &mut local_count, &mut resume, null_mut(),
            );
            let items = std::slice::from_raw_parts(buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW, local_count as usize);
            for it in items {
                let name = pwstr_to_string(it.lpServiceName);
                let display = pwstr_to_string(it.lpDisplayName);
                let startup = query_service_startup(scm, &name);
                rows.push(ServiceRow {
                    name, display,
                    status: it.ServiceStatusProcess.dwCurrentState,
                    pid: it.ServiceStatusProcess.dwProcessId,
                    startup,
                });
            }
            if ok != 0 || GetLastError() != ERROR_MORE_DATA || local_count == 0 { break; }
        }
    }
    CloseServiceHandle(scm);
    rows.sort_by(|a, b| {
        let ad = a.display.to_lowercase();
        let bd = b.display.to_lowercase();
        ad.cmp(&bd).then_with(|| a.name.cmp(&b.name))
    });
    rows
}

unsafe fn apply_service_filter(hwnd: HWND) {
    DATA.with(|d| {
        let mut d = d.borrow_mut();
        let filter = d.filter.trim().to_lowercase();
        d.services = if filter.is_empty() {
            d.services_all.clone()
        } else {
            d.services_all.iter().filter(|s| s.name.to_lowercase().contains(&filter) || s.display.to_lowercase().contains(&filter)).cloned().collect()
        };
        d.scroll = 0;
    });
    InvalidateRect(hwnd, null_mut(), FALSE);
}

unsafe fn refresh_services(hwnd: HWND) {
    let all = load_services_full();
    DATA.with(|d| { d.borrow_mut().services_all = all; });
    apply_service_filter(hwnd);
}

unsafe fn show_service_menu(hwnd: HWND, name: String, display: String, pid: u32) {
    let menu = CreatePopupMenu();
    if menu.is_null() { return; }
    AppendMenuW(menu, MF_STRING, CMD_SVC_COPY_NAME, wide("Copy service name").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_SVC_COPY_DISPLAY, wide("Copy display name").as_ptr());
    if pid > 0 {
        AppendMenuW(menu, MF_STRING, CMD_SVC_COPY_PID, wide("Copy PID").as_ptr());
    }
    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(menu, MF_STRING, CMD_SVC_OPEN, wide("Open Services").as_ptr());
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    let cmd = menu::track_popup_menu(hwnd, menu, pt.x, pt.y);
    match cmd {
        CMD_SVC_COPY_NAME => copy_to_clipboard(&name),
        CMD_SVC_COPY_DISPLAY => copy_to_clipboard(&display),
        CMD_SVC_COPY_PID => copy_to_clipboard(&pid.to_string()),
        CMD_SVC_OPEN => {
            let _ = ShellExecuteW(null_mut(), wide("open").as_ptr(), wide("services.msc").as_ptr(), null_mut(), null_mut(), SW_SHOWNORMAL);
        }
        _ => {}
    }
}

unsafe fn copy_to_clipboard(text: &str) {
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    let w = wide(text);
    if OpenClipboard(null_mut()) == 0 {
        return;
    }
    EmptyClipboard();
    let hmem = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2);
    if !hmem.is_null() {
        let dst = GlobalLock(hmem) as *mut u16;
        if !dst.is_null() {
            std::ptr::copy_nonoverlapping(w.as_ptr(), dst, w.len());
            GlobalUnlock(hmem);
            SetClipboardData(13, hmem as _);
        }
    }
    CloseClipboard();
}

unsafe fn sort_procs(rows: &mut [ProcRow], col: SortCol, desc: bool) {
    rows.sort_by(|a, b| {
        let ord = match col {
            SortCol::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            SortCol::Status => a.status.cmp(&b.status),
            SortCol::Pid => a.pid.cmp(&b.pid),
            SortCol::Cpu => a.cpu_pct.partial_cmp(&b.cpu_pct).unwrap_or(std::cmp::Ordering::Equal),
            SortCol::Ram => a.ram_mb.partial_cmp(&b.ram_mb).unwrap_or(std::cmp::Ordering::Equal),
            SortCol::User => a.user.to_lowercase().cmp(&b.user.to_lowercase()),
            SortCol::Threads => a.threads.cmp(&b.threads),
            SortCol::Handles => a.handles.cmp(&b.handles),
        };
        if desc { ord.reverse() } else { ord }
    });
}

fn walk_tree(
    idx: usize,
    depth: i32,
    rows: &mut [ProcRow],
    children: &HashMap<u32, Vec<usize>>,
    collapsed: &HashSet<u32>,
    visited: &mut [bool],
    out: &mut Vec<(usize, i32)>,
) {
    visited[idx] = true;
    let pid = rows[idx].pid;
    let kids = children.get(&pid).cloned().unwrap_or_default();
    let has_kids = kids.iter().any(|&k| !visited[k]);
    rows[idx].has_kids = has_kids;
    out.push((idx, depth));
    if has_kids && !collapsed.contains(&pid) {
        for k in kids {
            if !visited[k] {
                walk_tree(k, depth + 1, rows, children, collapsed, visited, out);
            }
        }
    }
}

fn arrange_tree(rows: Vec<ProcRow>, collapsed: &HashSet<u32>) -> Vec<ProcRow> {
    let n = rows.len();
    if n == 0 { return rows; }
    let mut pid_to_idx: HashMap<u32, usize> = HashMap::with_capacity(n);
    for (i, p) in rows.iter().enumerate() {
        pid_to_idx.insert(p.pid, i);
    }
    let mut children: HashMap<u32, Vec<usize>> = HashMap::new();
    let mut is_child = vec![false; n];
    for (i, p) in rows.iter().enumerate() {
        if p.ppid != p.pid && p.ppid != 0 {
            if let Some(&pi) = pid_to_idx.get(&p.ppid) {
                if pi != i {
                    children.entry(p.ppid).or_default().push(i);
                    is_child[i] = true;
                }
            }
        }
    }
    let mut rows = rows;
    let mut visited = vec![false; n];
    let mut order: Vec<(usize, i32)> = Vec::with_capacity(n);
    for i in 0..n {
        if !is_child[i] && !visited[i] {
            walk_tree(i, 0, &mut rows, &children, collapsed, &mut visited, &mut order);
        }
    }
    for i in 0..n {
        if !visited[i] {
            walk_tree(i, 0, &mut rows, &children, collapsed, &mut visited, &mut order);
        }
    }
    let mut slots: Vec<Option<ProcRow>> = rows.into_iter().map(Some).collect();
    let mut out = Vec::with_capacity(order.len());
    for (idx, depth) in order {
        if let Some(mut p) = slots[idx].take() {
            p.depth = depth;
            out.push(p);
        }
    }
    out
}

unsafe fn load_user_rows(stats: &HashMap<String, (usize, f64, f64)>) -> Vec<UserRow> {
    let mut rows: Vec<UserRow> = Vec::new();
    let mut ptr: *mut WTS_SESSION_INFOW = null_mut();
    let mut count: u32 = 0;
    if WTSEnumerateSessionsW(WTS_CURRENT_SERVER_HANDLE, 0, 1, &mut ptr, &mut count) != 0 && !ptr.is_null() {
        let sessions = std::slice::from_raw_parts(ptr, count as usize);
        for s in sessions {
            let mut user_ptr: *mut u16 = null_mut();
            let mut bytes: u32 = 0;
            let mut user = String::new();
            if WTSQuerySessionInformationW(WTS_CURRENT_SERVER_HANDLE, s.SessionId, WTSUserName, &mut user_ptr, &mut bytes) != 0 && !user_ptr.is_null() && bytes > 0 {
                let n = (bytes as usize / 2).min(256);
                user = String::from_utf16_lossy(std::slice::from_raw_parts(user_ptr, n)).trim_end_matches('\0').to_string();
                WTSFreeMemory(user_ptr as *mut core::ffi::c_void);
            }
            if user.is_empty() { continue; }
            let mut dom_ptr: *mut u16 = null_mut();
            let mut dbytes: u32 = 0;
            let mut domain = String::new();
            if WTSQuerySessionInformationW(WTS_CURRENT_SERVER_HANDLE, s.SessionId, WTSDomainName, &mut dom_ptr, &mut dbytes) != 0 && !dom_ptr.is_null() && dbytes > 0 {
                let n = (dbytes as usize / 2).min(256);
                domain = String::from_utf16_lossy(std::slice::from_raw_parts(dom_ptr, n)).trim_end_matches('\0').to_string();
                WTSFreeMemory(dom_ptr as *mut core::ffi::c_void);
            }
            let mut st_ptr: *mut u16 = null_mut();
            let mut st_bytes: u32 = 0;
            let mut state = String::from("Unknown");
            if WTSQuerySessionInformationW(WTS_CURRENT_SERVER_HANDLE, s.SessionId, WTSConnectState, &mut st_ptr, &mut st_bytes) != 0 && !st_ptr.is_null() && st_bytes >= 4 {
                let code = *(st_ptr as *const i32);
                state = if code == WTSActive { "Active" }
                    else if code == WTSConnected { "Connected" }
                    else if code == WTSConnectQuery { "Connecting" }
                    else if code == WTSShadow { "Shadow" }
                    else if code == WTSDisconnected { "Disconnected" }
                    else if code == WTSIdle { "Idle" }
                    else if code == WTSListen { "Listening" }
                    else if code == WTSReset { "Resetting" }
                    else if code == WTSDown { "Down" }
                    else if code == WTSInit { "Initializing" }
                    else { "Unknown" }.to_string();
                WTSFreeMemory(st_ptr as *mut core::ffi::c_void);
            }
            let (procs, cpu_pct, ram_mb) = stats.get(&user.to_lowercase()).copied().unwrap_or((0, 0.0, 0.0));
            rows.push(UserRow { name: user, domain, session: s.SessionId, state, procs, cpu_pct, ram_mb });
        }
        WTSFreeMemory(ptr as *mut core::ffi::c_void);
    }
    if rows.is_empty() {
        // Fallback: aggregate distinct process owners when WTS enumeration is unavailable.
        let mut keys: Vec<(String, (usize, f64, f64))> = stats.iter()
            .filter(|(k, _)| k.as_str() != "—" && k.as_str() != "system idle")
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        keys.sort_by(|a, b| b.1.2.partial_cmp(&a.1.2).unwrap_or(std::cmp::Ordering::Equal));
        for (name, (procs, cpu_pct, ram_mb)) in keys {
            rows.push(UserRow { name, domain: String::new(), session: 0, state: "Active".to_string(), procs, cpu_pct, ram_mb });
        }
    }
    rows.sort_by(|a, b| {
        let au = a.name.to_lowercase();
        let bu = b.name.to_lowercase();
        au.cmp(&bu).then_with(|| a.session.cmp(&b.session))
    });
    rows
}

unsafe fn refresh_data(hwnd: HWND) {
    let ticks = GetTickCount64();
    let now_wall = ticks * 10_000;
    let (prev_times, prev_wall, filter, sort_col, sort_desc, cpus, susp_set, eco_set, mut users, view, tree_mode, collapsed) = DATA.with(|d| {
        let d = d.borrow();
        (
            d.prev_times.clone(), d.prev_wall, d.filter.trim().to_lowercase(), d.sort_col, d.sort_desc,
            d.cpu_count as f64, d.suspended.clone(), d.efficiency.clone(), d.user_cache.clone(),
            d.view, d.tree_mode, d.collapsed.clone(),
        )
    });
    let wall_delta = if prev_wall > 0 && now_wall > prev_wall { (now_wall - prev_wall) as f64 } else { 0.0 };
    let svc_map = if view == ViewMode::Services { Some(service_status_map()) } else { None };
    let want_handles = view == ViewMode::Details;

    let mut rows = Vec::with_capacity(256);
    let mut new_times = HashMap::with_capacity(256);
    let mut all_pids: HashSet<u32> = HashSet::with_capacity(256);
    let mut user_stats: HashMap<String, (usize, f64, f64)> = HashMap::new();
    let mut cpu_sum = 0.0f64;

    let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
    if snap != INVALID_HANDLE_VALUE {
        let mut pe: PROCESSENTRY32W = std::mem::zeroed();
        pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut pe) != 0 {
            loop {
                let len = pe.szExeFile.iter().position(|&c| c == 0).unwrap_or(pe.szExeFile.len());
                let name = String::from_utf16_lossy(&pe.szExeFile[..len]);
                let pid = pe.th32ProcessID;
                let ppid = pe.th32ParentProcessID;
                let (ram_mb, cpu_time, handles) = proc_stats(pid, want_handles);
                new_times.insert(pid, cpu_time);
                all_pids.insert(pid);
                let cpu_pct = if wall_delta > 0.0 && pid > 0 {
                    if let Some(&old) = prev_times.get(&pid) {
                        if cpu_time >= old {
                            ((cpu_time - old) as f64 / (wall_delta * cpus) * 100.0).clamp(0.0, 100.0)
                        } else { 0.0 }
                    } else { 0.0 }
                } else { 0.0 };
                cpu_sum += cpu_pct;
                if filter.is_empty() || name.to_lowercase().contains(&filter) {
                    let user = if let Some(u) = users.get(&pid) {
                        u.clone()
                    } else {
                        let u = resolve_process_user(pid);
                        users.insert(pid, u.clone());
                        u
                    };
                    let status = if susp_set.contains(&pid) { 2 } else if eco_set.contains(&pid) { 1 } else { 0 };
                    let st = user_stats.entry(user.to_lowercase()).or_insert((0usize, 0.0, 0.0));
                    st.0 += 1;
                    st.1 += cpu_pct;
                    st.2 += ram_mb;
                    rows.push(ProcRow {
                        pid, ppid, name, ram_mb, cpu_pct, threads: pe.cntThreads, handles, user, status,
                        depth: 0, has_kids: false,
                    });
                }
                if Process32NextW(snap, &mut pe) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }

    users.retain(|pid, _| all_pids.contains(pid));
    sort_procs(&mut rows, sort_col, sort_desc);
    let rows = if tree_mode && view == ViewMode::Processes {
        arrange_tree(rows, &collapsed)
    } else {
        rows
    };
    let new_user_rows = if view == ViewMode::Users {
        Some(load_user_rows(&user_stats))
    } else {
        None
    };

    let mut ms: MEMORYSTATUSEX = std::mem::zeroed();
    ms.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    let _ = GlobalMemoryStatusEx(&mut ms);
    let total_gb = ms.ullTotalPhys as f64 / (1024.0 * 1024.0 * 1024.0);
    let used_gb = (ms.ullTotalPhys.saturating_sub(ms.ullAvailPhys)) as f64 / (1024.0 * 1024.0 * 1024.0);
    let total_cpu = cpu_sum.clamp(0.0, 100.0);

    let (net_in, net_out, nic_name, nic_speed) = read_network_totals();
    let (gpu_pct, disk_pct, disk_r, disk_w) = read_pdh();

    DATA.with(|d| {
        let mut d = d.borrow_mut();
        d.procs = rows;
        if d.selected_pid == 0 || !d.procs.iter().any(|p| p.pid == d.selected_pid) {
            d.selected_pid = d.procs.first().map(|p| p.pid).unwrap_or(0);
        }
        let live: HashSet<u32> = d.procs.iter().map(|p| p.pid).collect();
        d.suspended.retain(|pid| live.contains(pid));
        d.efficiency.retain(|pid| live.contains(pid));
        d.user_cache = users;
        if let Some(map) = svc_map {
            let upd = |rows: &mut Vec<ServiceRow>| {
                for r in rows.iter_mut() {
                    if let Some(&(st, pid)) = map.get(&r.name) { r.status = st; r.pid = pid; }
                }
            };
            upd(&mut d.services_all);
            upd(&mut d.services);
        }
        if let Some(ur) = new_user_rows {
            d.user_rows = ur;
        }
        if d.view == ViewMode::Users {
            if d.sel_user_session == 0 || !d.user_rows.iter().any(|u| u.session == d.sel_user_session) {
                d.sel_user_session = d.user_rows.first().map(|u| u.session).unwrap_or(0);
            }
        }
        d.prev_times = new_times;
        d.prev_wall = now_wall;
        d.total_cpu = total_cpu;
        d.ram_used_gb = used_gb;
        d.ram_total_gb = total_gb;
        d.ram_pct = ms.dwMemoryLoad;
        d.gpu_pct = gpu_pct;
        d.disk_pct = disk_pct;
        d.disk_read_mbs = disk_r;
        d.disk_write_mbs = disk_w;
        d.nic_name = nic_name;
        d.nic_link_mbps = nic_speed;
        d.uptime_secs = ticks / 1000;

        if wall_delta > 0.0 {
            let secs = wall_delta / 10_000_000.0;
            if d.prev_net_in > 0 && net_in >= d.prev_net_in {
                d.net_down_mbps = ((net_in - d.prev_net_in) as f64 * 8.0) / (secs * 1_000_000.0);
            }
            if d.prev_net_out > 0 && net_out >= d.prev_net_out {
                d.net_up_mbps = ((net_out - d.prev_net_out) as f64 * 8.0) / (secs * 1_000_000.0);
            }
            d.net_mbps = d.net_down_mbps + d.net_up_mbps;
            d.prev_net_in = net_in;
            d.prev_net_out = net_out;

            let push = |q: &mut VecDeque<f64>, v: f64| {
                q.push_back(v);
                while q.len() > HIST_LEN { q.pop_front(); }
            };
            push(&mut d.cpu_hist, total_cpu);
            push(&mut d.mem_hist, ms.dwMemoryLoad as f64);
            push(&mut d.disk_hist, disk_pct);
            let net_v = d.net_mbps;
            push(&mut d.net_hist, net_v);
            push(&mut d.gpu_hist, gpu_pct);
        } else {
            d.prev_net_in = net_in;
            d.prev_net_out = net_out;
        }
        if d.boost_ticks > 0 {
            d.boost_ticks -= 1;
            if d.boost_ticks == 0 {
                d.boost_msg.clear();
            }
        }
    });
    InvalidateRect(hwnd, null_mut(), FALSE);
}

unsafe fn boost_ram(hwnd: HWND) {
    let mut ms_before: MEMORYSTATUSEX = std::mem::zeroed();
    ms_before.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    GlobalMemoryStatusEx(&mut ms_before);

    let pids: Vec<u32> = DATA.with(|d| d.borrow().procs.iter().map(|p| p.pid).collect());
    for pid in pids {
        if pid <= 4 { continue; }
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA, FALSE, pid);
        if !h.is_null() {
            let _ = K32EmptyWorkingSet(h);
            CloseHandle(h);
        }
    }

    let mut ms_after: MEMORYSTATUSEX = std::mem::zeroed();
    ms_after.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    GlobalMemoryStatusEx(&mut ms_after);
    let freed_mb = ms_after.ullAvailPhys.saturating_sub(ms_before.ullAvailPhys) as f64 / (1024.0 * 1024.0);
    DATA.with(|d| {
        let mut d = d.borrow_mut();
        d.boost_msg = if freed_mb >= 1.0 {
            format!("+{:.0} MB", freed_mb)
        } else {
            "Trimmed".to_string()
        };
        d.boost_ticks = 4;
    });
    refresh_data(hwnd);
}

fn pt_in(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn card_rect(w: i32, i: i32) -> RECT {
    let gap = 10;
    let cw = (w - 32 - gap * 4) / 5;
    RECT {
        left: 16 + i * (cw + gap),
        top: TITLE_H + 12,
        right: 16 + i * (cw + gap) + cw,
        bottom: HDR_H - 10,
    }
}

fn col_bounds(w: i32) -> (i32, i32, i32, i32, i32, i32) {
    // Status, PID, CPU, Memory, User, Threads
    (w - 530, w - 426, w - 360, w - 296, w - 202, w - 82)
}

struct TitleRects {
    tabs: RECT,
    items: [RECT; 5],
    min: RECT,
    max: RECT,
    close: RECT,
}

const TAB_HITS: [i32; 5] = [HIT_SORT, HIT_STARTUP_BTN, HIT_SERVICES_BTN, HIT_USERS_BTN, HIT_DETAILS_BTN];

fn title_rects(w: i32) -> TitleRects {
    const WIDTHS: [i32; 5] = [90, 76, 80, 64, 72];
    let total: i32 = WIDTHS.iter().sum::<i32>() + 8;
    let left = (w - total) / 2;
    let top = (TITLE_H - 32) / 2;
    let tabs = RECT { left, top, right: left + total, bottom: top + 32 };
    let mut items: [RECT; 5] = [RECT { left: 0, top: 0, right: 0, bottom: 0 }; 5];
    let mut x = left + 4;
    for (i, wd) in WIDTHS.iter().enumerate() {
        items[i] = RECT { left: x, top: top + 3, right: x + *wd, bottom: top + 32 - 3 };
        x += *wd;
    }
    let bw = 36;
    let bh = 28;
    let bt = (TITLE_H - bh) / 2;
    // Close fills a full-height caption column flush to the top-right corner; Min/Max keep compact pills.
    let col = 46;
    let close = RECT { left: w - col, top: 0, right: w, bottom: TITLE_H };
    let max = RECT { left: close.left - bw, top: bt, right: close.left, bottom: bt + bh };
    let min = RECT { left: max.left - bw, top: bt, right: max.left, bottom: bt + bh };
    TitleRects { tabs, items, min, max, close }
}

struct FooterRects {
    group: RECT,
    refresh: RECT,
    tree: RECT,
    pin: RECT,
    sort: RECT,
    boost: RECT,
    filter: RECT,
    end: RECT,
}

fn footer_rects(w: i32, h: i32, view: ViewMode) -> FooterRects {
    let top = h - FOOTER_H + 10;
    let bot = h - 10;
    let mk = |left: i32, right: i32| RECT { left, top, right, bottom: bot };
    let show_tree = view == ViewMode::Processes;
    let cell = 34;
    let gl = 14;
    let gr = gl + cell * if show_tree { 3 } else { 2 };
    let (refresh, tree, pin) = if show_tree {
        (mk(gl, gl + cell), mk(gl + cell, gl + 2 * cell), mk(gl + 2 * cell, gl + 3 * cell))
    } else {
        (mk(gl, gl + cell), RECT { left: 0, top: 0, right: 0, bottom: 0 }, mk(gl + cell, gl + 2 * cell))
    };
    let sort_l = gr + 10;
    let end = mk(w - 14 - 88, w - 14);
    let boost = mk(end.left - 10 - 114, end.left - 10);
    FooterRects {
        group: mk(gl, gr),
        refresh,
        tree,
        pin,
        sort: mk(sort_l, sort_l + 108),
        boost,
        filter: mk(w / 2 - 145, w / 2 + 145),
        end,
    }
}

fn back_btn_rect() -> RECT {
    RECT { left: 28, top: HDR_H + 14, right: 146, bottom: HDR_H + 42 }
}

fn detail_col_bounds(w: i32) -> (i32, i32, i32, i32, i32, i32) {
    // PID, User, CPU, Memory, Threads, Handles
    (w - 530, w - 470, w - 316, w - 240, w - 154, w - 86)
}

fn user_col_bounds(w: i32) -> (i32, i32, i32, i32, i32) {
    // Session, Status, Processes, CPU, Memory
    (w - 424, w - 364, w - 252, w - 170, w - 84)
}

fn hit_test(w: i32, h: i32, x: i32, y: i32) -> i32 {
    if y < TITLE_H {
        let tr = title_rects(w);
        for i in 0..5 {
            if pt_in(&tr.items[i], x, y) { return TAB_HITS[i]; }
        }
        if pt_in(&tr.close, x, y) { return HIT_WIN_CLOSE; }
        if pt_in(&tr.max, x, y) { return HIT_WIN_MAX; }
        if pt_in(&tr.min, x, y) { return HIT_WIN_MIN; }
        return HIT_NONE;
    }
    for i in 0..5 {
        if pt_in(&card_rect(w, i), x, y) {
            return HIT_CARD_BASE - i;
        }
    }
    let view = DATA.with(|d| d.borrow().view);
    if matches!(view, ViewMode::Perf(_)) {
        return if pt_in(&back_btn_rect(), x, y) { HIT_BACK } else { HIT_NONE };
    }

    let fr = footer_rects(w, h, view);
    if pt_in(&fr.refresh, x, y) { return HIT_REFRESH; }
    if pt_in(&fr.pin, x, y) { return HIT_PIN; }
    if view == ViewMode::Processes && pt_in(&fr.tree, x, y) { return HIT_TREE_BTN; }
    if view == ViewMode::Processes && pt_in(&fr.sort, x, y) { return HIT_SORT; }
    if view == ViewMode::Processes && pt_in(&fr.boost, x, y) { return HIT_BOOST; }
    if matches!(view, ViewMode::Processes | ViewMode::Details | ViewMode::Services) && pt_in(&fr.filter, x, y) {
        return HIT_FILTER;
    }
    if matches!(view, ViewMode::Processes | ViewMode::Details) && pt_in(&fr.end, x, y) { return HIT_END; }

    if view == ViewMode::Startup {
        let list_top = HDR_H + TBL_HDR_H;
        let list_bot = h - FOOTER_H;
        if x >= 16 && x < w - 16 && y >= list_top && y < list_bot {
            let idx = (y - list_top) / ROW_H;
            let len = DATA.with(|d| d.borrow().startup.len() as i32);
            if idx >= 0 && idx < len {
                return idx;
            }
        }
        return HIT_NONE;
    }
    if view == ViewMode::Services {
        let list_top = HDR_H + TBL_HDR_H;
        let list_bot = h - FOOTER_H;
        if x >= 16 && x < w - 16 && y >= list_top && y < list_bot {
            let (scroll, len) = DATA.with(|d| { let d = d.borrow(); (d.scroll, d.services.len() as i32) });
            let idx = (y - list_top) / ROW_H + scroll;
            if idx >= 0 && idx < len {
                return idx;
            }
        }
        return HIT_NONE;
    }
    if view == ViewMode::Users {
        let list_top = HDR_H + TBL_HDR_H;
        let list_bot = h - FOOTER_H;
        if x >= 16 && x < w - 16 && y >= list_top && y < list_bot {
            let (scroll, len) = DATA.with(|d| { let d = d.borrow(); (d.scroll, d.user_rows.len() as i32) });
            let idx = (y - list_top) / ROW_H + scroll;
            if idx >= 0 && idx < len {
                return idx;
            }
        }
        return HIT_NONE;
    }

    let th_top = HDR_H;
    let th_bot = HDR_H + TBL_HDR_H;
    if view == ViewMode::Details {
        if y >= th_top && y < th_bot && x >= 16 && x < w - 16 {
            let (col_pid, col_user, col_cpu, col_ram, col_thr, col_handles) = detail_col_bounds(w);
            if x < col_pid { return HIT_COL_BASE; }
            if x < col_user { return HIT_COL_BASE - 2; }
            if x < col_cpu { return HIT_COL_BASE - 5; }
            if x < col_ram { return HIT_COL_BASE - 3; }
            if x < col_thr { return HIT_COL_BASE - 4; }
            if x < col_handles { return HIT_COL_BASE - 6; }
            return HIT_COL_BASE - 7;
        }
    } else if y >= th_top && y < th_bot && x >= 16 && x < w - 16 {
        let (col_status, col_pid, col_cpu, col_ram, col_user, col_thr) = col_bounds(w);
        if x < col_status { return HIT_COL_BASE; }
        if x < col_pid { return HIT_COL_BASE - 1; }
        if x < col_cpu { return HIT_COL_BASE - 2; }
        if x < col_ram { return HIT_COL_BASE - 3; }
        if x < col_user { return HIT_COL_BASE - 4; }
        if x < col_thr { return HIT_COL_BASE - 5; }
        return HIT_COL_BASE - 6;
    }

    let list_top = HDR_H + TBL_HDR_H;
    let list_bot = h - FOOTER_H;
    if x >= 16 && x < w - 16 && y >= list_top && y < list_bot {
        let (scroll, len) = DATA.with(|d| { let d = d.borrow(); (d.scroll, d.procs.len() as i32) });
        let idx = (y - list_top) / ROW_H + scroll;
        if idx >= 0 && idx < len {
            return idx;
        }
    }
    HIT_NONE
}

unsafe fn round_rect_fill(dc: HDC, r: &RECT, rad: i32, fill: u32, border: Option<u32>) {
    let br = CreateSolidBrush(fill);
    let pen = match border {
        Some(bc) => CreatePen(PS_SOLID, 1, bc),
        None => GetStockObject(NULL_PEN) as HPEN,
    };
    let ob = SelectObject(dc, br as HGDIOBJ);
    let op = SelectObject(dc, pen as HGDIOBJ);
    if rad > 0 {
        RoundRect(dc, r.left, r.top, r.right, r.bottom, rad * 2, rad * 2);
    } else {
        Rectangle(dc, r.left, r.top, r.right, r.bottom);
    }
    SelectObject(dc, op);
    SelectObject(dc, ob);
    DeleteObject(br as HGDIOBJ);
    if border.is_some() { DeleteObject(pen as HGDIOBJ); }
}

unsafe fn draw_text(dc: HDC, text: &str, r: &RECT, font: HFONT, color: u32, flags: u32) {
    let mut rc = *r;
    let buf = wide(text);
    let of = SelectObject(dc, font as HGDIOBJ);
    let oc = SetTextColor(dc, color);
    SetBkMode(dc, TRANSPARENT as i32);
    DrawTextW(dc, buf.as_ptr(), buf.len() as i32 - 1, &mut rc, flags | DT_NOPREFIX);
    SelectObject(dc, of);
    SetTextColor(dc, oc);
}

unsafe fn text_width(dc: HDC, font: HFONT, text: &str) -> i32 {
    let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    let buf = wide(text);
    let of = SelectObject(dc, font as HGDIOBJ);
    DrawTextW(dc, buf.as_ptr(), buf.len() as i32 - 1, &mut rc, DT_SINGLELINE | DT_CALCRECT | DT_NOPREFIX);
    SelectObject(dc, of);
    rc.right - rc.left
}

unsafe fn make_font(px: i32, weight: i32, face: &str) -> HFONT {
    CreateFontW(
        -px, 0, 0, 0, weight, 0, 0, 0,
        DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32,
        6, DEFAULT_PITCH as u32, wide(face).as_ptr(),
    )
}

fn tv_parts(c: u32) -> (u16, u16, u16) {
    let r = (c & 0xFF) as u16;
    let g = ((c >> 8) & 0xFF) as u16;
    let b = ((c >> 16) & 0xFF) as u16;
    (r << 8 | r, g << 8 | g, b << 8 | b)
}

unsafe fn grad_v(dc: HDC, r: &RECT, top: u32, bot: u32) {
    let (tr, tg, tb) = tv_parts(top);
    let (br, bg, bb) = tv_parts(bot);
    let mut vs = [
        TRIVERTEX { x: r.left, y: r.top, Red: tr, Green: tg, Blue: tb, Alpha: 0xFF00 },
        TRIVERTEX { x: r.right, y: r.bottom, Red: br, Green: bg, Blue: bb, Alpha: 0xFF00 },
    ];
    let mesh = [GRADIENT_RECT { UpperLeft: 0, LowerRight: 1 }];
    GradientFill(dc, vs.as_mut_ptr(), 2, mesh.as_ptr() as *const core::ffi::c_void, 1, GRADIENT_FILL_RECT_V);
}

unsafe fn grad_h(dc: HDC, r: &RECT, left: u32, right: u32) {
    let (lr, lg, lb) = tv_parts(left);
    let (rr, rg, rb) = tv_parts(right);
    let mut vs = [
        TRIVERTEX { x: r.left, y: r.top, Red: lr, Green: lg, Blue: lb, Alpha: 0xFF00 },
        TRIVERTEX { x: r.right, y: r.bottom, Red: rr, Green: rg, Blue: rb, Alpha: 0xFF00 },
    ];
    let mesh = [GRADIENT_RECT { UpperLeft: 0, LowerRight: 1 }];
    GradientFill(dc, vs.as_mut_ptr(), 2, mesh.as_ptr() as *const core::ffi::c_void, 1, GRADIENT_FILL_RECT_H);
}


unsafe fn round_stroke(dc: HDC, r: &RECT, rad: i32, col: u32) {
    let pen = CreatePen(PS_SOLID, 1, col);
    let op = SelectObject(dc, pen as HGDIOBJ);
    let ob = SelectObject(dc, GetStockObject(NULL_BRUSH));
    RoundRect(dc, r.left, r.top, r.right, r.bottom, rad * 2, rad * 2);
    SelectObject(dc, ob);
    SelectObject(dc, op);
    DeleteObject(pen as HGDIOBJ);
}

unsafe fn round_grad_v(dc: HDC, r: &RECT, rad: i32, top: u32, bot: u32, border: Option<u32>) {
    let saved = SaveDC(dc);
    let rgn = CreateRoundRectRgn(r.left, r.top, r.right + 1, r.bottom + 1, rad * 2 + 1, rad * 2 + 1);
    SelectClipRgn(dc, rgn);
    grad_v(dc, r, top, bot);
    RestoreDC(dc, saved);
    DeleteObject(rgn as HGDIOBJ);
    if let Some(bc) = border {
        round_stroke(dc, r, rad, bc);
    }
}

unsafe fn round_grad_h(dc: HDC, r: &RECT, rad: i32, left: u32, right: u32, border: Option<u32>) {
    let saved = SaveDC(dc);
    let rgn = CreateRoundRectRgn(r.left, r.top, r.right + 1, r.bottom + 1, rad * 2 + 1, rad * 2 + 1);
    SelectClipRgn(dc, rgn);
    grad_h(dc, r, left, right);
    RestoreDC(dc, saved);
    DeleteObject(rgn as HGDIOBJ);
    if let Some(bc) = border {
        round_stroke(dc, r, rad, bc);
    }
}

thread_local! {
    static PAINT_BUF: std::cell::Cell<(*mut u32, i32, i32)> = std::cell::Cell::new((null_mut(), 0, 0));
}

fn px_to_col(p: u32) -> u32 {
    ((p & 0xFF) << 16) | (p & 0xFF00) | ((p >> 16) & 0xFF)
}

fn buf_get(x: i32, y: i32) -> Option<u32> {
    PAINT_BUF.with(|b| {
        let (ptr, w, h) = b.get();
        if ptr.is_null() || x < 0 || y < 0 || x >= w || y >= h {
            None
        } else {
            Some(unsafe { px_to_col(*ptr.add((y * w + x) as usize)) })
        }
    })
}

fn buf_set(x: i32, y: i32, col: u32) {
    PAINT_BUF.with(|b| {
        let (ptr, w, h) = b.get();
        if !ptr.is_null() && x >= 0 && y >= 0 && x < w && y < h {
            unsafe { *ptr.add((y * w + x) as usize) = px_to_col(col); }
        }
    });
}

fn round_cov(x: i32, y: i32, l: f32, t: f32, rr: f32, b: f32, rad: f32) -> u32 {
    const N: i32 = 8;
    let mut inside = 0u32;
    for sy in 0..N {
        let fy = y as f32 + (sy as f32 + 0.5) / N as f32;
        if fy < t || fy > b { continue; }
        let dy = if fy < t + rad { t + rad - fy } else if fy > b - rad { fy - (b - rad) } else { 0.0 };
        for sx in 0..N {
            let fx = x as f32 + (sx as f32 + 0.5) / N as f32;
            if fx < l || fx > rr { continue; }
            let dx = if fx < l + rad { l + rad - fx } else if fx > rr - rad { fx - (rr - rad) } else { 0.0 };
            if dx * dx + dy * dy <= rad * rad { inside += 1; }
        }
    }
    inside
}

unsafe fn aa_round_corners<D: FnOnce(), C: Fn(i32, i32) -> u32>(
    r: &RECT,
    rad: i32,
    border: Option<u32>,
    draw_base: D,
    color_at: C,
) {
    let box_sz = rad + 2;
    let lf = r.left as f32;
    let tf = r.top as f32;
    let rr = (r.right + 1) as f32;
    let bf = (r.bottom + 1) as f32;
    let rf = rad as f32;
    let corners = [
        (r.left - 1, r.top - 1),
        (r.right - rad, r.top - 1),
        (r.left - 1, r.bottom - rad),
        (r.right - rad, r.bottom - rad),
    ];
    let active = PAINT_BUF.with(|bb| !bb.get().0.is_null());
    if !active || rad <= 0 {
        draw_base();
        return;
    }
    let n = (box_sz * box_sz) as usize;
    let mut saved: Vec<Vec<u32>> = Vec::with_capacity(4);
    for &(bx, by) in &corners {
        let mut v = vec![0u32; n];
        for yy in 0..box_sz {
            for xx in 0..box_sz {
                if let Some(c) = buf_get(bx + xx, by + yy) {
                    v[(yy * box_sz + xx) as usize] = c;
                }
            }
        }
        saved.push(v);
    }
    draw_base();
    for (ci, &(bx, by)) in corners.iter().enumerate() {
        for yy in 0..box_sz {
            for xx in 0..box_sz {
                let x = bx + xx;
                let y = by + yy;
                let cov_out = round_cov(x, y, lf, tf, rr, bf, rf) as f32 / 64.0;
                let bgc = saved[ci][(yy * box_sz + xx) as usize];
                let fill_c = color_at(x, y);
                let col = if let Some(bc) = border {
                    let cov_in = round_cov(x, y, lf + 1.0, tf + 1.0, rr - 1.0, bf - 1.0, (rf - 1.0).max(0.0)) as f32 / 64.0;
                    let with_border = blend(bc, bgc, cov_out);
                    blend(fill_c, with_border, cov_in)
                } else {
                    blend(fill_c, bgc, cov_out)
                };
                buf_set(x, y, col);
            }
        }
    }
}

unsafe fn aa_fill(dc: HDC, r: &RECT, rad: i32, fill: u32) {
    aa_round_corners(r, rad, None, || round_rect_fill(dc, r, rad, fill, None), |_x, _y| fill);
}

unsafe fn aa_grad_v(dc: HDC, r: &RECT, rad: i32, top: u32, bot: u32, border: Option<u32>) {
    let span = (r.bottom - r.top).max(1) as f32;
    let top_y = r.top;
    aa_round_corners(r, rad, border, || round_grad_v(dc, r, rad, top, bot, border), |_x, y| {
        let t = ((y - top_y) as f32 / span).clamp(0.0, 1.0);
        blend(bot, top, t)
    });
}

unsafe fn aa_grad_h(dc: HDC, r: &RECT, rad: i32, left: u32, right: u32, border: Option<u32>) {
    let span = (r.right - r.left).max(1) as f32;
    let left_x = r.left;
    aa_round_corners(r, rad, border, || round_grad_h(dc, r, rad, left, right, border), |x, _y| {
        let t = ((x - left_x) as f32 / span).clamp(0.0, 1.0);
        blend(right, left, t)
    });
}

unsafe fn fill_clip_round(dc: HDC, outer: &RECT, rad: i32, band: &RECT, col: u32) {
    let saved = SaveDC(dc);
    let rgn = CreateRoundRectRgn(outer.left, outer.top, outer.right + 1, outer.bottom + 1, rad * 2 + 1, rad * 2 + 1);
    SelectClipRgn(dc, rgn);
    let br = CreateSolidBrush(col);
    FillRect(dc, band, br);
    DeleteObject(br as HGDIOBJ);
    RestoreDC(dc, saved);
    DeleteObject(rgn as HGDIOBJ);
}

unsafe fn draw_area_graph(
    dc: HDC,
    r: &RECT,
    hist: &VecDeque<f64>,
    max_val: f64,
    col: u32,
    card_bg: u32,
    grid_col: Option<u32>,
    stroke_px: i32,
) {
    let w = (r.right - r.left).max(4);
    let h = (r.bottom - r.top).max(4);
    if let Some(gc) = grid_col {
        let gp = CreatePen(PS_SOLID, 1, gc);
        let op = SelectObject(dc, gp as HGDIOBJ);
        for i in 1..4 {
            let gy = r.top + (h * i) / 4;
            MoveToEx(dc, r.left, gy, null_mut());
            LineTo(dc, r.right, gy);
        }
        for i in 1..6 {
            let gx = r.left + (w * i) / 6;
            MoveToEx(dc, gx, r.top, null_mut());
            LineTo(dc, gx, r.bottom);
        }
        SelectObject(dc, op);
        DeleteObject(gp as HGDIOBJ);
    }
    let n = hist.len();
    if n < 2 { return; }
    let scale = max_val.max(1.0);
    let mut pts = Vec::with_capacity(n + 2);
    for (i, &v) in hist.iter().enumerate() {
        let x = r.left + ((i as f64 / (n - 1) as f64) * w as f64).round() as i32;
        let frac = (v / scale).clamp(0.0, 1.0);
        let y = r.bottom - (frac * (h - 2) as f64).round() as i32 - 1;
        pts.push(POINT { x, y });
    }
    let mut poly = Vec::with_capacity(n + 2);
    poly.push(POINT { x: r.left, y: r.bottom });
    poly.extend_from_slice(&pts);
    poly.push(POINT { x: r.right, y: r.bottom });
    // Ferrum sparkline: gradient area fill below the curve that fades toward
    // the card bottom.
    let rgn = CreatePolygonRgn(poly.as_ptr(), poly.len() as i32, 1);
    if !rgn.is_null() {
        let saved = SaveDC(dc);
        SelectClipRgn(dc, rgn);
        grad_v(dc, r, blend(col, card_bg, 0.46), blend(col, card_bg, 0.02));
        RestoreDC(dc, saved);
        DeleteObject(rgn as HGDIOBJ);
    }

    // Soft glow under the line, then the crisp stroke on top.
    let glow = CreatePen(PS_SOLID, stroke_px + 2, blend(col, card_bg, 0.30));
    let op2 = SelectObject(dc, glow as HGDIOBJ);
    Polyline(dc, pts.as_ptr(), pts.len() as i32);
    SelectObject(dc, op2);
    DeleteObject(glow as HGDIOBJ);

    let pen = CreatePen(PS_SOLID, stroke_px, col);
    let op3 = SelectObject(dc, pen as HGDIOBJ);
    Polyline(dc, pts.as_ptr(), pts.len() as i32);
    SelectObject(dc, op3);
    DeleteObject(pen as HGDIOBJ);
}

fn fmt_uptime(secs: u64) -> String {
    let d = secs / 86400;
    let h = (secs % 86400) / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if d > 0 { format!("{}d {:02}:{:02}:{:02}", d, h, m, s) } else { format!("{:02}:{:02}:{:02}", h, m, s) }
}

fn paint_table_glass(panel: &RECT, rows_top: i32, list_bot: i32, base: u32) {
    let pw = (panel.right - panel.left - 2).max(1) as f32;
    let ph = (list_bot - rows_top).max(1) as f32;
    let lights: [(f32, f32, f32, f32, u32, f32); 3] = [
        (0.38, 0.34, 0.58, 0.38, rgb(120, 150, 200), 0.24),
        (0.14, 0.02, 0.40, 0.26, rgb(45, 212, 191), 0.14),
        (0.70, 0.78, 0.50, 0.28, rgb(129, 140, 248), 0.15),
    ];
    let (ptr, bw, bh) = PAINT_BUF.with(|bb| bb.get());
    if ptr.is_null() { return; }
    let l = panel.left + 1;
    let r = panel.right - 1;
    let t = panel.top + 1;
    let b = panel.bottom - 1;
    let rad = 11.0f32;
    for y in rows_top..list_bot {
        if y < 0 || y >= bh { continue; }
        for x in (panel.left + 1)..panel.right {
            if x < 0 || x >= bw { continue; }
            let mut inside = true;
            let near_l = x < l + rad as i32;
            let near_r = x > r - rad as i32;
            let near_t = y < t + rad as i32;
            let near_b = y > b - rad as i32;
            if near_l && near_t {
                let dx = (l + rad as i32 - x) as f32;
                let dy = (t + rad as i32 - y) as f32;
                inside = dx * dx + dy * dy <= (rad + 0.5).powi(2);
            } else if near_r && near_t {
                let dx = (x - (r - rad as i32)) as f32;
                let dy = (t + rad as i32 - y) as f32;
                inside = dx * dx + dy * dy <= (rad + 0.5).powi(2);
            } else if near_l && near_b {
                let dx = (l + rad as i32 - x) as f32;
                let dy = (y - (b - rad as i32)) as f32;
                inside = dx * dx + dy * dy <= (rad + 0.5).powi(2);
            } else if near_r && near_b {
                let dx = (x - (r - rad as i32)) as f32;
                let dy = (y - (b - rad as i32)) as f32;
                inside = dx * dx + dy * dy <= (rad + 0.5).powi(2);
            }
            if !inside { continue; }
            let u = (x - (panel.left + 1)) as f32 / pw;
            let v = (y - rows_top) as f32 / ph;
            let mut col = base;
            for &(cx, cy, rx, ry, lc, strength) in &lights {
                let nx = (u - cx) / rx;
                let ny = (v - cy) / ry;
                let d2 = nx * nx + ny * ny;
                if d2 < 1.0 {
                    let wgt = 1.0 - d2.sqrt();
                    let sm = wgt * wgt * (3.0 - 2.0 * wgt);
                    col = blend(lc, col, strength * sm);
                }
            }
            unsafe { *ptr.add((y * bw + x) as usize) = px_to_col(col); }
        }
    }
}

unsafe fn paint_filter(dc: HDC, r: &RECT, d: &AppData, pal: Palette, f_body: HFONT, f_icon: HFONT, placeholder: &str) {
    let filter_fill = if pal.dark { rgb(24, 38, 52) } else { pal.card };
    let filter_border = if d.filter_focused { pal.accent } else if pal.dark { rgb(56, 74, 98) } else { pal.border };
    aa_grad_v(dc, r, 8, filter_fill, filter_fill, Some(filter_border));
    let f_owned;
    let f_txt = if d.filter.is_empty() {
        if d.filter_focused { "|" } else { placeholder }
    } else if d.filter_focused {
        f_owned = format!("{}|", d.filter);
        &f_owned
    } else {
        &d.filter
    };
    draw_text(dc, f_txt, &RECT { left: r.left + 12, top: r.top, right: r.right - 30, bottom: r.bottom }, f_body, if d.filter.is_empty() && !d.filter_focused { pal.dim } else { pal.text }, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
    draw_text(dc, "\u{E721}", &RECT { left: r.right - 28, top: r.top, right: r.right - 8, bottom: r.bottom }, f_icon, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
}

unsafe fn draw_tree_glyph(dc: HDC, r: &RECT, col: u32) {
    let cx = (r.left + r.right) / 2;
    let cy = (r.top + r.bottom) / 2;
    let (x0, y0) = (cx - 8, cy - 8);
    let pen = CreatePen(PS_SOLID, 2, col);
    let op = SelectObject(dc, pen as HGDIOBJ);
    MoveToEx(dc, x0 + 4, y0 + 3, null_mut());
    LineTo(dc, x0 + 4, y0 + 13);
    MoveToEx(dc, x0 + 4, y0 + 9, null_mut());
    LineTo(dc, x0 + 8, y0 + 6);
    LineTo(dc, x0 + 12, y0 + 6);
    SelectObject(dc, op);
    DeleteObject(pen as HGDIOBJ);
    let br = CreateSolidBrush(col);
    let ob = SelectObject(dc, br as HGDIOBJ);
    let on = SelectObject(dc, GetStockObject(NULL_PEN) as HGDIOBJ);
    for &(nx, ny) in &[(x0 + 4, y0 + 3), (x0 + 4, y0 + 13), (x0 + 12, y0 + 6)] {
        Ellipse(dc, nx - 2, ny - 2, nx + 3, ny + 3);
    }
    SelectObject(dc, on);
    SelectObject(dc, ob);
    DeleteObject(br as HGDIOBJ);
}

unsafe fn paint_titlebar(mem: HDC, w: i32, d: &AppData, pal: Palette, f_semi: HFONT, f_tab: HFONT, f_win: HFONT, maximized: bool) {
    let tr = title_rects(w);
    if !pal.dark {
        let bg = CreateSolidBrush(pal.bg);
        FillRect(mem, &RECT { left: 0, top: 0, right: w, bottom: TITLE_H }, bg);
        DeleteObject(bg as HGDIOBJ);
    }
    let line = if pal.dark { rgb(34, 49, 66) } else { pal.border };
    round_rect_fill(mem, &RECT { left: 0, top: TITLE_H - 1, right: w, bottom: TITLE_H }, 0, line, None);

    let ic = APP_ICON.with(|i| *i.borrow());
    if !ic.is_null() {
        DrawIconEx(mem, 18, (TITLE_H - 20) / 2, ic, 20, 20, 0, null_mut(), DI_NORMAL);
    }
    draw_text(mem, "Ferrum Tasks", &RECT { left: 46, top: 0, right: (tr.tabs.left - 10).max(120), bottom: TITLE_H }, f_semi, pal.text, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);

    // Segmented view-tab pill centered in the titlebar.
    let box_fill = if pal.dark { rgb(24, 37, 51) } else { pal.card };
    let box_border = if pal.dark { rgb(48, 64, 86) } else { pal.border };
    round_rect_fill(mem, &tr.tabs, 10, box_fill, Some(box_border));
    let active_idx: Option<usize> = match d.view {
        ViewMode::Processes => Some(0),
        ViewMode::Startup => Some(1),
        ViewMode::Services => Some(2),
        ViewMode::Users => Some(3),
        ViewMode::Details => Some(4),
        ViewMode::Perf(_) => None,
    };
    let labels = ["Processes", "Startup", "Services", "Users", "Details"];
    for i in 0..5 {
        let r = tr.items[i];
        let act = active_idx == Some(i);
        let hov = d.hover == TAB_HITS[i];
        if act {
            if pal.dark {
                let halo = RECT { left: r.left, top: r.top - 1, right: r.right, bottom: r.bottom + 1 };
                aa_fill(mem, &halo, 9, blend(rgb(96, 165, 250), pal.bg, 0.20));
            }
            let (top_c, bot_c, bd_c) = if pal.dark {
                (blend(pal.accent, pal.card, 0.46), blend(pal.accent, pal.card, 0.28), blend(pal.accent, rgb(255, 255, 255), 0.22))
            } else {
                (blend(pal.accent, rgb(255, 255, 255), 0.92), pal.accent, blend(pal.accent, rgb(0, 0, 0), 0.10))
            };
            aa_grad_v(mem, &r, 7, top_c, bot_c, Some(bd_c));
        } else if hov {
            round_rect_fill(mem, &r, 7, pal.row_hov, None);
        }
        let col = if act {
            rgb(255, 255, 255)
        } else if hov {
            pal.text
        } else if pal.dark {
            blend(pal.text, pal.dim, 0.55)
        } else {
            pal.dim
        };
        draw_text(mem, labels[i], &r, if act { f_semi } else { f_tab }, col, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
    }

    // Caption buttons
    let max_glyph = if maximized { "\u{E923}" } else { "\u{E922}" };
    for (r, glyph, hid, is_close) in [
        (&tr.min, "\u{E921}", HIT_WIN_MIN, false),
        (&tr.max, max_glyph, HIT_WIN_MAX, false),
        (&tr.close, "\u{E8BB}", HIT_WIN_CLOSE, true),
    ] {
        let hov = d.hover == hid;
        if hov {
            if is_close {
                round_rect_fill(mem, r, 0, WIN_CLOSE_HOVER, None);
            } else {
                round_rect_fill(mem, r, 7, pal.row_hov, Some(if pal.dark { rgb(56, 74, 98) } else { pal.border }));
            }
        }
        draw_text(mem, glyph, r, f_win, if hov && is_close { rgb(255, 255, 255) } else { pal.text }, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
    }
}

struct FooterOpts {
    sort: bool,
    tree: bool,
    filter: Option<&'static str>,
    boost: bool,
    end: bool,
}

unsafe fn group_cell_bg(dc: HDC, r: &RECT, pal: Palette, hovered: bool, active: bool) -> u32 {
    let inset = RECT { left: r.left + 3, top: r.top + 3, right: r.right - 3, bottom: r.bottom - 3 };
    if active {
        aa_grad_v(dc, &inset, 6, blend(pal.accent, pal.card, 0.60), blend(pal.accent, pal.card, 0.40), Some(blend(pal.accent, pal.card, 0.88)));
        rgb(255, 255, 255)
    } else if hovered {
        round_rect_fill(dc, &inset, 6, pal.row_hov, Some(if pal.dark { rgb(56, 74, 98) } else { pal.border }));
        pal.text
    } else if pal.dark {
        blend(pal.text, pal.dim, 0.35)
    } else {
        pal.dim
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn paint_footer(
    mem: HDC, w: i32, h: i32, d: &AppData, pal: Palette,
    f_fbtn: HFONT, f_ficon: HFONT, f_foot: HFONT, f_icon_s: HFONT,
    sort_lbl: &str, opts: FooterOpts,
) {
    let fr = footer_rects(w, h, d.view);
    let gfill = if pal.dark { rgb(25, 38, 53) } else { pal.card };
    let gborder = if pal.dark { rgb(48, 64, 86) } else { pal.border };
    round_rect_fill(mem, &fr.group, 9, gfill, Some(gborder));

    let fg = group_cell_bg(mem, &fr.refresh, pal, d.hover == HIT_REFRESH, false);
    draw_text(mem, "\u{E72C}", &fr.refresh, f_ficon, fg, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

    let div_col = blend(gborder, gfill, 0.55);
    if opts.tree {
        let fg = group_cell_bg(mem, &fr.tree, pal, d.hover == HIT_TREE_BTN, d.tree_mode);
        draw_tree_glyph(mem, &fr.tree, fg);
        round_rect_fill(mem, &RECT { left: fr.tree.left, top: fr.tree.top + 8, right: fr.tree.left + 1, bottom: fr.tree.bottom - 8 }, 0, div_col, None);
    }
    round_rect_fill(mem, &RECT { left: fr.refresh.right, top: fr.refresh.top + 8, right: fr.refresh.right + 1, bottom: fr.refresh.bottom - 8 }, 0, div_col, None);
    let fg = group_cell_bg(mem, &fr.pin, pal, d.hover == HIT_PIN, d.always_on_top);
    draw_text(mem, "\u{E718}", &fr.pin, f_ficon, fg, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

    if opts.sort {
        let hov = d.hover == HIT_SORT;
        let (top_c, bot_c, bd_c, fg) = if hov {
            (blend(pal.accent, pal.card, 0.26), blend(pal.accent, pal.card, 0.14), blend(pal.accent, pal.card, 0.65), pal.text)
        } else if pal.dark {
            (rgb(38, 52, 69), rgb(28, 40, 55), rgb(56, 74, 98), pal.text)
        } else {
            (pal.card, pal.card, pal.border, pal.text)
        };
        aa_grad_v(mem, &fr.sort, 8, top_c, bot_c, Some(bd_c));
        let tw = text_width(mem, f_fbtn, sort_lbl);
        let total = tw + 18;
        let sx = (fr.sort.left + fr.sort.right) / 2 - total / 2;
        draw_text(mem, sort_lbl, &RECT { left: sx, top: fr.sort.top, right: sx + tw, bottom: fr.sort.bottom }, f_fbtn, fg, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
        draw_text(mem, "\u{E70D}", &RECT { left: sx + tw + 2, top: fr.sort.top, right: sx + total, bottom: fr.sort.bottom }, f_ficon, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
    }

    if opts.boost {
        let boost_ok = !d.boost_msg.is_empty();
        let boost_lbl = if boost_ok { d.boost_msg.as_str() } else { "Boost RAM" };
        if pal.dark {
            let glow = RECT { left: fr.boost.left - 2, top: fr.boost.top - 2, right: fr.boost.right + 2, bottom: fr.boost.bottom + 2 };
            aa_fill(mem, &glow, 11, blend(rgb(96, 165, 250), pal.bg, if d.hover == HIT_BOOST { 0.42 } else { 0.24 }));
            let (lc, rc) = if boost_ok {
                (rgb(52, 211, 153), rgb(56, 189, 248))
            } else if d.hover == HIT_BOOST {
                (rgb(125, 240, 252), rgb(129, 160, 255))
            } else {
                (rgb(103, 232, 249), rgb(129, 140, 248))
            };
            aa_grad_h(mem, &fr.boost, 8, lc, rc, None);
            let fg = rgb(10, 22, 40);
            if boost_ok {
                draw_text(mem, boost_lbl, &fr.boost, f_fbtn, fg, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            } else {
                let tw = text_width(mem, f_fbtn, boost_lbl);
                let total = tw + 16 + 6;
                let sx = (fr.boost.left + fr.boost.right) / 2 - total / 2;
                draw_text(mem, "\u{E945}", &RECT { left: sx, top: fr.boost.top, right: sx + 16, bottom: fr.boost.bottom }, f_ficon, fg, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                draw_text(mem, boost_lbl, &RECT { left: sx + 22, top: fr.boost.top, right: sx + total, bottom: fr.boost.bottom }, f_fbtn, fg, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
            }
        } else {
            let boost_bg = if boost_ok { blend(pal.ok, pal.card, 0.22) } else if d.hover == HIT_BOOST { pal.row_hov } else { pal.card };
            let boost_fg = if boost_ok { pal.ok } else { pal.accent };
            round_rect_fill(mem, &fr.boost, 8, boost_bg, Some(pal.border));
            if boost_ok {
                draw_text(mem, boost_lbl, &fr.boost, f_fbtn, boost_fg, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            } else {
                let tw = text_width(mem, f_fbtn, boost_lbl);
                let total = tw + 16 + 6;
                let sx = (fr.boost.left + fr.boost.right) / 2 - total / 2;
                draw_text(mem, "\u{E945}", &RECT { left: sx, top: fr.boost.top, right: sx + 16, bottom: fr.boost.bottom }, f_ficon, boost_fg, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                draw_text(mem, boost_lbl, &RECT { left: sx + 22, top: fr.boost.top, right: sx + total, bottom: fr.boost.bottom }, f_fbtn, boost_fg, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
            }
        }
    }

    if let Some(ph) = opts.filter {
        paint_filter(mem, &fr.filter, d, pal, f_foot, f_icon_s, ph);
    }

    if opts.end {
        let has_sel = d.selected_pid > 0;
        if pal.dark {
            if has_sel {
                let hov = d.hover == HIT_END;
                let (tc, bc, bd, fg) = if hov {
                    (rgb(205, 52, 68), rgb(160, 36, 52), rgb(248, 113, 113), rgb(255, 255, 255))
                } else {
                    (rgb(74, 40, 52), rgb(58, 30, 40), rgb(122, 58, 70), rgb(244, 156, 166))
                };
                aa_grad_v(mem, &fr.end, 8, tc, bc, Some(bd));
                draw_text(mem, "End task", &fr.end, f_fbtn, fg, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            } else {
                aa_grad_v(mem, &fr.end, 8, rgb(28, 39, 56), rgb(22, 31, 46), Some(rgb(46, 62, 86)));
                draw_text(mem, "End task", &fr.end, f_fbtn, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            }
        } else {
            round_rect_fill(mem, &fr.end, 8, if has_sel && d.hover == HIT_END { pal.danger } else if has_sel { blend(pal.danger, pal.card, 0.16) } else { pal.card }, Some(pal.border));
            draw_text(mem, "End task", &fr.end, f_fbtn, if has_sel && d.hover == HIT_END { rgb(255, 255, 255) } else if has_sel { pal.danger } else { pal.dim }, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
        }
    }
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() { return; }
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    if w <= 0 || h <= 0 { EndPaint(hwnd, &ps); return; }

    let mem = CreateCompatibleDC(hdc);
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = w;
    bmi.bmiHeader.biHeight = -h;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;
    let mut bits: *mut core::ffi::c_void = null_mut();
    let mut bmp = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if bmp.is_null() {
        bmp = CreateCompatibleBitmap(hdc, w, h);
        bits = null_mut();
    }
    let (bw, bh) = if bits.is_null() { (0, 0) } else { (w, h) };
    PAINT_BUF.with(|b| b.set((bits as *mut u32, bw, bh)));
    let old_bmp = SelectObject(mem, bmp as HGDIOBJ);

    let f_title = make_font(12, 600, "Segoe UI Variable Text");
    let f_big = make_font(20, 600, "Segoe UI Variable Display");
    let f_huge = make_font(26, 600, "Segoe UI Variable Display");
    let f_body = make_font(13, 400, "Segoe UI Variable Text");
    let f_semi = make_font(13, 600, "Segoe UI Variable Text");
    let f_mono = make_font(12, 400, "Cascadia Mono");
    let f_icon = make_font(13, 400, "Segoe Fluent Icons");
    let f_btn = make_font(11, 600, "Segoe UI Variable Text");
    let f_foot = make_font(12, 400, "Segoe UI Variable Text");
    let f_icon_s = make_font(12, 400, "Segoe Fluent Icons");
    let f_tab = make_font(12, 400, "Segoe UI Variable Text");
    let f_win = make_font(12, 400, "Segoe Fluent Icons");
    let f_fbtn = make_font(12, 600, "Segoe UI Variable Text");
    let f_ficon = make_font(14, 400, "Segoe Fluent Icons");

    DATA.with(|d| {
        let d = d.borrow();
        let pal = d.pal;
        if pal.dark {
            // Ferrum navy canvas with soft teal / indigo ambient light.
            grad_v(mem, &rc, rgb(18, 31, 44), rgb(21, 34, 46));
            let tl = RECT { left: 0, top: 0, right: w * 48 / 100, bottom: h * 42 / 100 };
            grad_h(mem, &tl, blend(rgb(45, 212, 191), pal.bg, 0.17), pal.bg);
            let tr = RECT { left: w * 58 / 100, top: 0, right: w, bottom: h * 58 / 100 };
            grad_h(mem, &tr, pal.bg, blend(rgb(129, 140, 248), pal.bg, 0.15));
            let bt = RECT { left: 0, top: (h - 150).max(0), right: w, bottom: h };
            grad_v(mem, &bt, pal.bg, blend(rgb(56, 189, 248), pal.bg, 0.06));
        } else {
            let bg = CreateSolidBrush(pal.bg);
            FillRect(mem, &rc, bg);
            DeleteObject(bg as HGDIOBJ);
        }

        paint_titlebar(mem, w, &d, pal, f_semi, f_tab, f_win, IsZoomed(hwnd) != 0);

        // Ferrum metric cards: rounded navy glass cards with a metric-coloured
        // top rim, tinted value text and gradient-filled sparklines.
        for i in 0..5 {
            let c = card_rect(w, i);
            let is_hov = d.hover == HIT_CARD_BASE - i;
            let is_act = matches!(d.view, ViewMode::Perf(k) if k.idx() as i32 == i);
            let acc = match i { 0 => pal.cpu, 1 => pal.accent, 2 => pal.disk, 3 => pal.net, _ => pal.gpu };
            let card_top = blend(acc, pal.card, if is_act { 0.32 } else if is_hov { 0.24 } else { 0.17 });
            let border = if is_act { acc } else if is_hov { blend(acc, pal.card, 0.8) } else { blend(acc, pal.border, 0.35) };
            if pal.dark {
                // Layered ambient glow hugging the top edge of the card.
                let glow_a = RECT { left: c.left + 2, top: c.top - 5, right: c.right - 2, bottom: c.bottom - 14 };
                let glow_b = RECT { left: c.left + 7, top: c.top - 2, right: c.right - 7, bottom: c.bottom - 12 };
                let ga = if is_act || is_hov { 0.18 } else { 0.10 };
                let gb = if is_act || is_hov { 0.34 } else { 0.20 };
                round_rect_fill(mem, &glow_a, 15, blend(acc, pal.bg, ga), None);
                round_rect_fill(mem, &glow_b, 13, blend(acc, pal.bg, gb), None);
            }
            round_grad_v(mem, &c, 12, card_top, pal.card, Some(border));
            // Bright top rim highlight.
            let rim = RECT { left: c.left + 6, top: c.top + 1, right: c.right - 6, bottom: c.top + 3 };
            if rim.right > rim.left {
                round_rect_fill(mem, &rim, 1, blend(acc, rgb(255, 255, 255), if is_act { 0.50 } else { 0.26 }), None);
            }
            let label_col = if pal.dark { blend(pal.text, pal.dim, 0.42) } else { pal.dim };
            let sp_r = RECT { left: c.left + 72, top: c.top + 30, right: c.right - 10, bottom: c.bottom - 10 };
            match i {
                0 => {
                    draw_text(mem, "CPU", &RECT { left: c.left + 10, top: c.top + 7, right: c.right - 10, bottom: c.top + 23 }, f_title, label_col, DT_SINGLELINE | DT_LEFT);
                    draw_text(mem, &format!("{:.1}%", d.total_cpu), &RECT { left: c.left + 10, top: c.top + 26, right: c.left + 70, bottom: c.bottom - 10 }, f_big, pal.cpu, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                    draw_area_graph(mem, &sp_r, &d.cpu_hist, 100.0, pal.cpu, pal.card, None, 2);
                }
                1 => {
                    draw_text(mem, &format!("MEM  {:.1}/{:.0}G", d.ram_used_gb, d.ram_total_gb), &RECT { left: c.left + 10, top: c.top + 7, right: c.right - 6, bottom: c.top + 23 }, f_title, label_col, DT_SINGLELINE | DT_LEFT | DT_END_ELLIPSIS);
                    draw_text(mem, &format!("{}%", d.ram_pct), &RECT { left: c.left + 10, top: c.top + 26, right: c.left + 68, bottom: c.bottom - 10 }, f_big, pal.accent, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                    draw_area_graph(mem, &sp_r, &d.mem_hist, 100.0, pal.accent, pal.card, None, 2);
                }
                2 => {
                    draw_text(mem, &format!("DISK  R{:.1} W{:.1}", d.disk_read_mbs, d.disk_write_mbs), &RECT { left: c.left + 10, top: c.top + 7, right: c.right - 6, bottom: c.top + 23 }, f_title, label_col, DT_SINGLELINE | DT_LEFT | DT_END_ELLIPSIS);
                    draw_text(mem, &format!("{:.0}%", d.disk_pct), &RECT { left: c.left + 10, top: c.top + 26, right: c.left + 68, bottom: c.bottom - 10 }, f_big, pal.disk, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                    draw_area_graph(mem, &sp_r, &d.disk_hist, 100.0, pal.disk, pal.card, None, 2);
                }
                3 => {
                    let nm = d.net_hist.iter().copied().fold(1.0f64, f64::max);
                    draw_text(mem, &format!("NET  ↓{:.1} ↑{:.1}", d.net_down_mbps, d.net_up_mbps), &RECT { left: c.left + 10, top: c.top + 7, right: c.right - 6, bottom: c.top + 23 }, f_title, label_col, DT_SINGLELINE | DT_LEFT | DT_END_ELLIPSIS);
                    let val_col = if pal.dark { rgb(226, 244, 238) } else { pal.text };
                    draw_text(mem, &format!("{:.1}", d.net_mbps), &RECT { left: c.left + 10, top: c.top + 26, right: c.left + 44, bottom: c.bottom - 10 }, f_big, val_col, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                    draw_text(mem, "Mb", &RECT { left: c.left + 44, top: c.top + 30, right: c.left + 72, bottom: c.bottom - 10 }, f_title, pal.net, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                    draw_area_graph(mem, &sp_r, &d.net_hist, nm, pal.net, pal.card, None, 2);
                }
                _ => {
                    draw_text(mem, "GPU 3D", &RECT { left: c.left + 10, top: c.top + 7, right: c.right - 10, bottom: c.top + 23 }, f_title, label_col, DT_SINGLELINE | DT_LEFT);
                    draw_text(mem, &format!("{:.0}%", d.gpu_pct), &RECT { left: c.left + 10, top: c.top + 26, right: c.left + 68, bottom: c.bottom - 10 }, f_big, pal.gpu, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                    draw_area_graph(mem, &sp_r, &d.gpu_hist, 100.0, pal.gpu, pal.card, None, 2);
                }
            }
        }

        match d.view {
            ViewMode::Perf(kind) => {
                let panel = RECT { left: 16, top: HDR_H + 2, right: w - 16, bottom: h - 16 };
                let panel_top = if pal.dark { rgb(35, 49, 65) } else { blend(pal.accent, pal.card, 0.02) };
                let panel_border = if pal.dark { rgb(55, 73, 96) } else { pal.border };
                round_grad_v(mem, &panel, 12, panel_top, pal.card, Some(panel_border));
                let back_r = back_btn_rect();
                aa_fill(mem, &back_r, 6, if d.hover == HIT_BACK { pal.row_sel } else { pal.row_hov });
                draw_text(mem, "← Processes", &back_r, f_semi, pal.text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

                let (hist, max_v, col, main_val, sub_label, stats): (&VecDeque<f64>, f64, u32, String, String, Vec<(&str, String)>) = match kind {
                    PerfKind::Cpu => (
                        &d.cpu_hist, 100.0, pal.accent,
                        format!("{:.1}%", d.total_cpu),
                        format!("{}  ·  {} logical processors", d.cpu_name, d.cpu_count),
                        vec![("Processes", format!("{}", d.procs.len())), ("Threads", format!("{}", d.procs.iter().map(|p| p.threads).sum::<u32>())), ("Up time", fmt_uptime(d.uptime_secs))],
                    ),
                    PerfKind::Mem => (
                        &d.mem_hist, 100.0, pal.accent,
                        format!("{}%", d.ram_pct),
                        format!("{:.1} / {:.1} GB physical memory in use", d.ram_used_gb, d.ram_total_gb),
                        vec![("In use", format!("{:.1} GB", d.ram_used_gb)), ("Available", format!("{:.1} GB", (d.ram_total_gb - d.ram_used_gb).max(0.0))), ("Total", format!("{:.1} GB", d.ram_total_gb))],
                    ),
                    PerfKind::Disk => (
                        &d.disk_hist, 100.0, pal.disk,
                        format!("{:.0}%", d.disk_pct),
                        "LogicalDisk (_Total)".to_string(),
                        vec![("Read speed", format!("{:.2} MB/s", d.disk_read_mbs)), ("Write speed", format!("{:.2} MB/s", d.disk_write_mbs)), ("Active time", format!("{:.1}%", d.disk_pct))],
                    ),
                    PerfKind::Net => {
                        let nm = d.net_hist.iter().copied().fold(1.0f64, f64::max);
                        (
                            &d.net_hist, nm, pal.net,
                            format!("{:.1} Mbps", d.net_mbps),
                            format!("{}  ·  Link {} Mbps", d.nic_name, d.nic_link_mbps),
                            vec![("Receive ↓", format!("{:.2} Mbps", d.net_down_mbps)), ("Send ↑", format!("{:.2} Mbps", d.net_up_mbps)), ("Scale max", format!("{:.1} Mbps", nm))],
                        )
                    }
                    PerfKind::Gpu => (
                        &d.gpu_hist, 100.0, pal.gpu,
                        format!("{:.1}%", d.gpu_pct),
                        d.gpu_name.clone(),
                        vec![("3D Engine", format!("{:.1}%", d.gpu_pct)), ("Peak (72s)", format!("{:.1}%", d.gpu_hist.iter().copied().fold(0.0f64, f64::max))), ("Average", format!("{:.1}%", d.gpu_hist.iter().sum::<f64>() / d.gpu_hist.len().max(1) as f64))],
                    ),
                };

                draw_text(mem, kind.title(), &RECT { left: back_r.right + 16, top: panel.top + 10, right: w - 220, bottom: panel.top + 42 }, f_huge, pal.text, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                draw_text(mem, &main_val, &RECT { left: w - 250, top: panel.top + 10, right: panel.right - 18, bottom: panel.top + 42 }, f_huge, col, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
                draw_text(mem, &sub_label, &RECT { left: back_r.right + 16, top: panel.top + 40, right: panel.right - 18, bottom: panel.top + 58 }, f_body, pal.dim, DT_SINGLELINE | DT_LEFT | DT_END_ELLIPSIS);

                let graph_r = RECT { left: panel.left + 20, top: panel.top + 68, right: panel.right - 20, bottom: panel.bottom - 94 };
                round_rect_fill(mem, &graph_r, 8, pal.bg, None);
                let inner_g = RECT { left: graph_r.left + 6, top: graph_r.top + 6, right: graph_r.right - 6, bottom: graph_r.bottom - 6 };
                draw_area_graph(mem, &inner_g, hist, max_v, col, pal.bg, Some(pal.grid), 2);

                let stat_top = panel.bottom - 76;
                let stat_w = 190;
                for (i, (label, val)) in stats.iter().enumerate() {
                    let sr = RECT { left: panel.left + 20 + i as i32 * (stat_w + 14), top: stat_top, right: panel.left + 20 + i as i32 * (stat_w + 14) + stat_w, bottom: panel.bottom - 18 };
                    round_rect_fill(mem, &sr, 8, pal.bg, None);
                    draw_text(mem, label, &RECT { left: sr.left + 12, top: sr.top + 8, right: sr.right - 12, bottom: sr.top + 24 }, f_title, pal.dim, DT_SINGLELINE | DT_LEFT);
                    draw_text(mem, val, &RECT { left: sr.left + 12, top: sr.top + 24, right: sr.right - 12, bottom: sr.bottom - 8 }, f_big, pal.text, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                }
            }
            ViewMode::Startup => {
                let th_top = HDR_H;
                draw_text(mem, "Startup Name  (click any row to Enable / Disable)", &RECT { left: 26, top: th_top, right: w - 210, bottom: th_top + TBL_HDR_H }, f_title, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                draw_text(mem, "Impact", &RECT { left: w - 200, top: th_top, right: w - 120, bottom: th_top + TBL_HDR_H }, f_title, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                draw_text(mem, "Status", &RECT { left: w - 120, top: th_top, right: w - 24, bottom: th_top + TBL_HDR_H }, f_title, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);

                let list_top = HDR_H + TBL_HDR_H;
                let list_bot = h - FOOTER_H;
                let panel = RECT { left: 16, top: list_top, right: w - 16, bottom: list_bot };
                let panel_top = if pal.dark { rgb(35, 49, 65) } else { blend(pal.accent, pal.card, 0.02) };
                let panel_border = if pal.dark { rgb(55, 73, 96) } else { pal.border };
                round_grad_v(mem, &panel, 12, panel_top, pal.card, Some(panel_border));
                if d.startup.is_empty() {
                    draw_text(mem, "No HKCU startup entries found.", &RECT { left: 16, top: list_top, right: w - 16, bottom: list_bot }, f_body, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                }
                for (i, it) in d.startup.iter().enumerate() {
                    let top = list_top + i as i32 * ROW_H + 1;
                    let bot = top + ROW_H - 2;
                    if bot > list_bot { break; }
                    let r_row = RECT { left: 18, top, right: w - 18, bottom: bot };
                    if d.hover == i as i32 {
                        round_rect_fill(mem, &r_row, 5, pal.row_hov, None);
                    } else if i % 2 == 1 {
                        round_rect_fill(mem, &r_row, 4, pal.row_alt, None);
                    }
                    let lc = format!("{} {}", it.name, it.command).to_lowercase();
                    let (imp_lbl, imp_col) = if lc.contains("steam") || lc.contains("discord") || lc.contains("spotify") || lc.contains("docker") || lc.contains("adobe") || lc.contains("teams") || lc.contains("epic") {
                        ("High", pal.danger)
                    } else if lc.contains("chrome") || lc.contains("edge") || lc.contains("brave") || lc.contains("onedrive") || lc.contains("slack") || lc.contains("code") {
                        ("Medium", rgb(232, 168, 56))
                    } else {
                        ("Low", pal.ok)
                    };
                    draw_text(mem, &it.name, &RECT { left: 28, top, right: 240, bottom: bot }, f_semi, pal.text, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
                    draw_text(mem, &it.command, &RECT { left: 250, top, right: w - 208, bottom: bot }, f_mono, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
                    let badge = RECT { left: w - 190, top: top + 5, right: w - 128, bottom: bot - 5 };
                    round_rect_fill(mem, &badge, 4, blend(imp_col, pal.card, 0.18), None);
                    draw_text(mem, imp_lbl, &badge, f_title, imp_col, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                    draw_text(mem, if it.enabled { "Enabled" } else { "Disabled" }, &RECT { left: w - 104, top, right: w - 26, bottom: bot }, f_semi, if it.enabled { pal.ok } else { pal.dim }, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
                }

                paint_footer(mem, w, h, &d, pal, f_fbtn, f_ficon, f_foot, f_icon_s, "", FooterOpts { sort: false, tree: false, filter: None, boost: false, end: false });
            }
            ViewMode::Services => {
                let th_top = HDR_H;
                let list_top = HDR_H + TBL_HDR_H;
                let list_bot = h - FOOTER_H;
                let panel = RECT { left: 16, top: th_top, right: w - 16, bottom: list_bot };
                let panel_top = if pal.dark { rgb(35, 49, 65) } else { blend(pal.accent, pal.card, 0.02) };
                let panel_border = if pal.dark { rgb(55, 73, 96) } else { pal.border };
                if pal.dark {
                    let base = rgb(31, 46, 62);
                    round_rect_fill(mem, &panel, 12, base, Some(panel_border));
                    paint_table_glass(&panel, th_top + TBL_HDR_H, list_bot, base);
                } else {
                    round_grad_v(mem, &panel, 12, panel_top, pal.card, Some(panel_border));
                }
                fill_clip_round(
                    mem, &panel, 12,
                    &RECT { left: panel.left, top: panel.top, right: panel.right, bottom: th_top + TBL_HDR_H },
                    if pal.dark { rgb(33, 47, 63) } else { pal.row_alt },
                );
                fill_clip_round(
                    mem, &panel, 12,
                    &RECT { left: panel.left, top: th_top + TBL_HDR_H - 1, right: panel.right, bottom: th_top + TBL_HDR_H },
                    if pal.dark { rgb(55, 73, 96) } else { pal.grid },
                );
                let col_status = w - 300;
                let col_startup = w - 196;
                let col_pid = w - 88;
                draw_text(mem, "Service", &RECT { left: 28, top: th_top, right: col_status - 8, bottom: th_top + TBL_HDR_H }, f_title, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                draw_text(mem, "Status", &RECT { left: col_status, top: th_top, right: col_startup - 8, bottom: th_top + TBL_HDR_H }, f_title, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                draw_text(mem, "Startup", &RECT { left: col_startup, top: th_top, right: col_pid - 8, bottom: th_top + TBL_HDR_H }, f_title, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                draw_text(mem, "PID", &RECT { left: col_pid, top: th_top, right: w - 24, bottom: th_top + TBL_HDR_H }, f_title, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);

                let vis = ((list_bot - list_top) / ROW_H).max(1) as usize;
                if d.services.is_empty() {
                    draw_text(mem, "No services found.", &RECT { left: 16, top: list_top, right: w - 16, bottom: list_bot }, f_body, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                }
                for (slot, (idx, s)) in d.services.iter().enumerate().skip(d.scroll.max(0) as usize).take(vis).enumerate() {
                    let top = list_top + slot as i32 * ROW_H + 1;
                    let bot = top + ROW_H - 2;
                    let is_hov = d.hover == idx as i32;
                    let r_row = RECT { left: panel.left + 8, top, right: panel.right - 8, bottom: bot };
                    if slot > 0 {
                        let div_col = if pal.dark { rgb(42, 58, 78) } else { pal.grid };
                        round_rect_fill(mem, &RECT { left: panel.left + 8, top: top - 1, right: panel.right - 8, bottom: top }, 0, div_col, None);
                    }
                    if is_hov {
                        round_rect_fill(mem, &r_row, 8, pal.row_hov, None);
                    } else if !pal.dark && slot % 2 == 1 {
                        round_rect_fill(mem, &r_row, 8, pal.row_alt, None);
                    }
                    draw_text(mem, &s.display, &RECT { left: 28, top, right: col_status - 8, bottom: bot }, f_body, pal.text, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
                    let (lbl, fg, base, bbase) = match s.status {
                        4 => {
                            if pal.dark { ("Running", rgb(134, 239, 172), rgb(74, 222, 128), rgb(74, 222, 128)) }
                            else { ("Running", rgb(21, 128, 61), rgb(34, 197, 94), rgb(22, 163, 74)) }
                        }
                        1 => ("Stopped", pal.dim, pal.dim, pal.dim),
                        _ => {
                            let lbl = match s.status { 2 => "Starting", 3 => "Stopping", 5 => "Resuming", 6 => "Pausing", 7 => "Paused", _ => "Unknown" };
                            if pal.dark { (lbl, rgb(253, 186, 116), rgb(251, 146, 60), rgb(251, 146, 60)) }
                            else { (lbl, rgb(161, 98, 7), rgb(251, 191, 36), rgb(217, 119, 6)) }
                        }
                    };
                    let tw = text_width(mem, f_title, lbl);
                    let pw = (tw + 16).min(col_startup - 8 - col_status);
                    let pill = RECT { left: col_status, top: top + 5, right: col_status + pw, bottom: bot - 5 };
                    let fill = blend(base, pal.card, if pal.dark { 0.20 } else { 0.16 });
                    let bd = blend(bbase, pal.card, 0.55);
                    aa_grad_v(mem, &pill, 7, fill, fill, Some(bd));
                    draw_text(mem, lbl, &pill, f_title, fg, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                    let startup_lbl = match s.startup { 0 => "Boot", 1 => "System", 2 => "Automatic", 3 => "Manual", 4 => "Disabled", _ => "—" };
                    draw_text(mem, startup_lbl, &RECT { left: col_startup, top, right: col_pid - 8, bottom: bot }, f_body, if s.startup == 4 { pal.dim } else { pal.text }, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                    let pid_txt = if s.pid > 0 { s.pid.to_string() } else { "—".to_string() };
                    draw_text(mem, &pid_txt, &RECT { left: col_pid, top, right: w - 24, bottom: bot }, f_mono, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
                }
                if d.services.len() > vis {
                    let track_h = (list_bot - list_top - 8).max(20);
                    let thumb_h = ((vis as f32 / d.services.len() as f32) * track_h as f32).round().max(24.0) as i32;
                    let max_sc = (d.services.len() - vis).max(1) as f32;
                    let thumb_y = list_top + 4 + ((d.scroll as f32 / max_sc) * (track_h - thumb_h) as f32).round() as i32;
                    round_rect_fill(mem, &RECT { left: w - 22, top: thumb_y, right: w - 18, bottom: thumb_y + thumb_h }, 2, pal.bar_bg, None);
                }

                paint_footer(mem, w, h, &d, pal, f_fbtn, f_ficon, f_foot, f_icon_s, "", FooterOpts { sort: false, tree: false, filter: Some("Filter services…"), boost: false, end: false });
            }
            ViewMode::Users => {
                let th_top = HDR_H;
                let list_top = HDR_H + TBL_HDR_H;
                let list_bot = h - FOOTER_H;
                let panel = RECT { left: 16, top: th_top, right: w - 16, bottom: list_bot };
                let panel_top = if pal.dark { rgb(35, 49, 65) } else { blend(pal.accent, pal.card, 0.02) };
                let panel_border = if pal.dark { rgb(55, 73, 96) } else { pal.border };
                if pal.dark {
                    let base = rgb(31, 46, 62);
                    round_rect_fill(mem, &panel, 12, base, Some(panel_border));
                    paint_table_glass(&panel, th_top + TBL_HDR_H, list_bot, base);
                } else {
                    round_grad_v(mem, &panel, 12, panel_top, pal.card, Some(panel_border));
                }
                fill_clip_round(
                    mem, &panel, 12,
                    &RECT { left: panel.left, top: panel.top, right: panel.right, bottom: th_top + TBL_HDR_H },
                    if pal.dark { rgb(33, 47, 63) } else { pal.row_alt },
                );
                fill_clip_round(
                    mem, &panel, 12,
                    &RECT { left: panel.left, top: th_top + TBL_HDR_H - 1, right: panel.right, bottom: th_top + TBL_HDR_H },
                    if pal.dark { rgb(55, 73, 96) } else { pal.grid },
                );
                let (col_session, col_status, col_procs, col_cpu, col_ram) = user_col_bounds(w);
                draw_text(mem, "User", &RECT { left: 28, top: th_top, right: col_session - 8, bottom: th_top + TBL_HDR_H }, f_title, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                draw_text(mem, "Session", &RECT { left: col_session, top: th_top, right: col_status - 8, bottom: th_top + TBL_HDR_H }, f_title, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
                draw_text(mem, "Status", &RECT { left: col_status, top: th_top, right: col_procs - 8, bottom: th_top + TBL_HDR_H }, f_title, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                draw_text(mem, "Processes", &RECT { left: col_procs, top: th_top, right: col_cpu - 8, bottom: th_top + TBL_HDR_H }, f_title, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
                draw_text(mem, "CPU", &RECT { left: col_cpu, top: th_top, right: col_ram - 8, bottom: th_top + TBL_HDR_H }, f_title, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
                draw_text(mem, "Memory", &RECT { left: col_ram, top: th_top, right: w - 24, bottom: th_top + TBL_HDR_H }, f_title, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);

                let vis = ((list_bot - list_top) / ROW_H).max(1) as usize;
                if d.user_rows.is_empty() {
                    draw_text(mem, "No active user sessions.", &RECT { left: 16, top: list_top, right: w - 16, bottom: list_bot }, f_body, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                }
                for (slot, (idx, u)) in d.user_rows.iter().enumerate().skip(d.scroll.max(0) as usize).take(vis).enumerate() {
                    let top = list_top + slot as i32 * ROW_H + 1;
                    let bot = top + ROW_H - 2;
                    let is_hov = d.hover == idx as i32;
                    let is_sel = u.session == d.sel_user_session;
                    let r_row = RECT { left: panel.left + 8, top, right: panel.right - 8, bottom: bot };
                    if slot > 0 {
                        let div_col = if pal.dark { rgb(42, 58, 78) } else { pal.grid };
                        round_rect_fill(mem, &RECT { left: panel.left + 8, top: top - 1, right: panel.right - 8, bottom: top }, 0, div_col, None);
                    }
                    if is_sel {
                        let lc = pal.row_sel;
                        let rc = blend(pal.accent, pal.row_sel, 0.12);
                        let bc = blend(pal.dim, pal.row_sel, 0.28);
                        round_grad_h(mem, &r_row, 8, lc, rc, Some(bc));
                    } else if is_hov {
                        round_rect_fill(mem, &r_row, 8, pal.row_hov, None);
                    } else if !pal.dark && slot % 2 == 1 {
                        round_rect_fill(mem, &r_row, 8, pal.row_alt, None);
                    }
                    let disp = if u.domain.is_empty() { u.name.clone() } else { format!("{}\\{}", u.domain, u.name) };
                    draw_text(mem, &disp, &RECT { left: 28, top, right: col_session - 8, bottom: bot }, if is_sel { f_semi } else { f_body }, pal.text, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
                    draw_text(mem, &u.session.to_string(), &RECT { left: col_session, top, right: col_status - 8, bottom: bot }, f_mono, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
                    let (lbl, fg, base, bbase) = match u.state.as_str() {
                        "Active" => {
                            if pal.dark { ("Active", rgb(134, 239, 172), rgb(74, 222, 128), rgb(74, 222, 128)) }
                            else { ("Active", rgb(21, 128, 61), rgb(34, 197, 94), rgb(22, 163, 74)) }
                        }
                        "Connected" => {
                            if pal.dark { ("Connected", rgb(125, 211, 252), rgb(56, 189, 248), rgb(56, 189, 248)) }
                            else { ("Connected", rgb(3, 105, 161), rgb(56, 189, 248), rgb(2, 132, 199)) }
                        }
                        "Disconnected" | "Idle" => {
                            let l = u.state.as_str();
                            if pal.dark { (l, rgb(253, 186, 116), rgb(251, 146, 60), rgb(251, 146, 60)) }
                            else { (l, rgb(161, 98, 7), rgb(251, 191, 36), rgb(217, 119, 6)) }
                        }
                        _ => (u.state.as_str(), pal.dim, pal.dim, pal.dim),
                    };
                    let tw = text_width(mem, f_title, lbl);
                    let pw = (tw + 16).min(col_procs - 8 - col_status);
                    let pill = RECT { left: col_status, top: top + 5, right: col_status + pw, bottom: bot - 5 };
                    let fill = blend(base, pal.card, if pal.dark { 0.20 } else { 0.16 });
                    let bd = blend(bbase, pal.card, 0.55);
                    aa_grad_v(mem, &pill, 7, fill, fill, Some(bd));
                    draw_text(mem, lbl, &pill, f_title, fg, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                    draw_text(mem, &u.procs.to_string(), &RECT { left: col_procs, top, right: col_cpu - 8, bottom: bot }, f_mono, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
                    draw_text(mem, &format!("{:.1}%", u.cpu_pct), &RECT { left: col_cpu, top, right: col_ram - 8, bottom: bot }, f_mono, if u.cpu_pct >= 5.0 { if pal.dark { pal.cpu } else { pal.accent } } else { pal.dim }, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
                    let mem_txt = if u.ram_mb >= 1024.0 { format!("{:.1} GB", u.ram_mb / 1024.0) } else { format!("{:.0} MB", u.ram_mb) };
                    draw_text(mem, &mem_txt, &RECT { left: col_ram, top, right: w - 24, bottom: bot }, f_mono, pal.text, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
                }
                if d.user_rows.len() > vis {
                    let track_h = (list_bot - list_top - 8).max(20);
                    let thumb_h = ((vis as f32 / d.user_rows.len() as f32) * track_h as f32).round().max(24.0) as i32;
                    let max_sc = (d.user_rows.len() - vis).max(1) as f32;
                    let thumb_y = list_top + 4 + ((d.scroll as f32 / max_sc) * (track_h - thumb_h) as f32).round() as i32;
                    round_rect_fill(mem, &RECT { left: w - 22, top: thumb_y, right: w - 18, bottom: thumb_y + thumb_h }, 2, pal.bar_bg, None);
                }
                paint_footer(mem, w, h, &d, pal, f_fbtn, f_ficon, f_foot, f_icon_s, "", FooterOpts { sort: false, tree: false, filter: None, boost: false, end: false });
            }
            ViewMode::Details => {
                let th_top = HDR_H;
                let list_top = HDR_H + TBL_HDR_H;
                let list_bot = h - FOOTER_H;
                let panel = RECT { left: 16, top: th_top, right: w - 16, bottom: list_bot };
                let panel_top = if pal.dark { rgb(35, 49, 65) } else { blend(pal.accent, pal.card, 0.02) };
                let panel_border = if pal.dark { rgb(55, 73, 96) } else { pal.border };
                if pal.dark {
                    let base = rgb(31, 46, 62);
                    round_rect_fill(mem, &panel, 12, base, Some(panel_border));
                    paint_table_glass(&panel, th_top + TBL_HDR_H, list_bot, base);
                } else {
                    round_grad_v(mem, &panel, 12, panel_top, pal.card, Some(panel_border));
                }
                fill_clip_round(
                    mem, &panel, 12,
                    &RECT { left: panel.left, top: panel.top, right: panel.right, bottom: th_top + TBL_HDR_H },
                    if pal.dark { rgb(33, 47, 63) } else { pal.row_alt },
                );
                fill_clip_round(
                    mem, &panel, 12,
                    &RECT { left: panel.left, top: th_top + TBL_HDR_H - 1, right: panel.right, bottom: th_top + TBL_HDR_H },
                    if pal.dark { rgb(55, 73, 96) } else { pal.grid },
                );
                let (col_pid, col_user, col_cpu, col_ram, col_thr, col_handles) = detail_col_bounds(w);
                let hdr_label = |label: &str, c: SortCol| -> String {
                    if d.sort_col == c { format!("{} {}", label, if d.sort_desc { "▼" } else { "▲" }) } else { label.to_string() }
                };
                let hdr_base = if pal.dark { blend(pal.text, pal.dim, 0.35) } else { pal.dim };
                let hcol = |c: SortCol, idx: i32| {
                    if d.sort_col == c { pal.accent } else if d.hover == HIT_COL_BASE - idx { pal.text } else { hdr_base }
                };
                draw_text(mem, &hdr_label("Name", SortCol::Name), &RECT { left: 28, top: th_top, right: col_pid - 8, bottom: th_top + TBL_HDR_H }, f_title, hcol(SortCol::Name, 0), DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                draw_text(mem, &hdr_label("PID", SortCol::Pid), &RECT { left: col_pid, top: th_top, right: col_user - 8, bottom: th_top + TBL_HDR_H }, f_title, hcol(SortCol::Pid, 2), DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
                draw_text(mem, &hdr_label("User", SortCol::User), &RECT { left: col_user, top: th_top, right: col_cpu - 8, bottom: th_top + TBL_HDR_H }, f_title, hcol(SortCol::User, 5), DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                draw_text(mem, &hdr_label("CPU", SortCol::Cpu), &RECT { left: col_cpu, top: th_top, right: col_ram - 8, bottom: th_top + TBL_HDR_H }, f_title, hcol(SortCol::Cpu, 3), DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
                draw_text(mem, &hdr_label("Memory", SortCol::Ram), &RECT { left: col_ram, top: th_top, right: col_thr - 8, bottom: th_top + TBL_HDR_H }, f_title, hcol(SortCol::Ram, 4), DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
                draw_text(mem, &hdr_label("Threads", SortCol::Threads), &RECT { left: col_thr, top: th_top, right: col_handles - 8, bottom: th_top + TBL_HDR_H }, f_title, hcol(SortCol::Threads, 6), DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
                draw_text(mem, &hdr_label("Handles", SortCol::Handles), &RECT { left: col_handles, top: th_top, right: w - 24, bottom: th_top + TBL_HDR_H }, f_title, hcol(SortCol::Handles, 7), DT_SINGLELINE | DT_VCENTER | DT_RIGHT);

                let vis = ((list_bot - list_top) / ROW_H).max(1) as usize;
                if d.procs.is_empty() {
                    draw_text(mem, "No matching processes.", &RECT { left: 16, top: list_top, right: w - 16, bottom: list_bot }, f_body, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                }
                for (slot, (idx, p)) in d.procs.iter().enumerate().skip(d.scroll.max(0) as usize).take(vis).enumerate() {
                    let top = list_top + slot as i32 * ROW_H + 1;
                    let bot = top + ROW_H - 2;
                    let is_sel = p.pid == d.selected_pid;
                    let is_hov = d.hover == idx as i32;
                    let r_row = RECT { left: panel.left + 8, top, right: panel.right - 8, bottom: bot };
                    if slot > 0 {
                        let div_col = if pal.dark { rgb(42, 58, 78) } else { pal.grid };
                        round_rect_fill(mem, &RECT { left: panel.left + 8, top: top - 1, right: panel.right - 8, bottom: top }, 0, div_col, None);
                    }
                    if is_sel {
                        let lc = pal.row_sel;
                        let rc = blend(pal.accent, pal.row_sel, 0.12);
                        let bc = blend(pal.dim, pal.row_sel, 0.28);
                        round_grad_h(mem, &r_row, 8, lc, rc, Some(bc));
                    } else if is_hov {
                        round_rect_fill(mem, &r_row, 8, pal.row_hov, None);
                    } else if !pal.dark && slot % 2 == 1 {
                        round_rect_fill(mem, &r_row, 8, pal.row_alt, None);
                    }
                    let iy = top + (bot - top - 16) / 2;
                    if let Some(ic) = proc_small_icon(&p.name, p.pid) {
                        DrawIconEx(mem, 28, iy, ic, 16, 16, 0, null_mut(), DI_NORMAL);
                    } else {
                        draw_text(mem, "\u{E756}", &RECT { left: 28, top, right: 44, bottom: bot }, f_icon, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                    }
                    draw_text(mem, &p.name, &RECT { left: 50, top, right: col_pid - 8, bottom: bot }, if is_sel { f_semi } else { f_body }, pal.text, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
                    draw_text(mem, &format!("{}", p.pid), &RECT { left: col_pid, top, right: col_user - 8, bottom: bot }, f_mono, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
                    draw_text(mem, &p.user, &RECT { left: col_user, top, right: col_cpu - 8, bottom: bot }, f_body, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
                    draw_text(mem, &format!("{:.1}%", p.cpu_pct), &RECT { left: col_cpu, top, right: col_ram - 8, bottom: bot }, f_mono, if p.cpu_pct >= 5.0 { if pal.dark { pal.cpu } else { pal.accent } } else { pal.dim }, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
                    draw_text(mem, &format!("{:.1} MB", p.ram_mb), &RECT { left: col_ram, top, right: col_thr - 8, bottom: bot }, f_mono, pal.text, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
                    draw_text(mem, &format!("{}", p.threads), &RECT { left: col_thr, top, right: col_handles - 8, bottom: bot }, f_mono, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
                    let hand_txt = if p.handles > 0 { p.handles.to_string() } else { "—".to_string() };
                    draw_text(mem, &hand_txt, &RECT { left: col_handles, top, right: w - 24, bottom: bot }, f_mono, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
                }
                if d.procs.len() > vis {
                    let track_h = (list_bot - list_top - 8).max(20);
                    let thumb_h = ((vis as f32 / d.procs.len() as f32) * track_h as f32).round().max(24.0) as i32;
                    let max_sc = (d.procs.len() - vis).max(1) as f32;
                    let thumb_y = list_top + 4 + ((d.scroll as f32 / max_sc) * (track_h - thumb_h) as f32).round() as i32;
                    round_rect_fill(mem, &RECT { left: w - 22, top: thumb_y, right: w - 18, bottom: thumb_y + thumb_h }, 2, pal.bar_bg, None);
                }
                paint_footer(mem, w, h, &d, pal, f_fbtn, f_ficon, f_foot, f_icon_s, "", FooterOpts { sort: false, tree: false, filter: Some("Filter details…"), boost: false, end: true });
            }
            ViewMode::Processes => {
                let th_top = HDR_H;
                let list_top = HDR_H + TBL_HDR_H;
                let list_bot = h - FOOTER_H;
                let panel = RECT { left: 16, top: th_top, right: w - 16, bottom: list_bot };
                let panel_top = if pal.dark { rgb(35, 49, 65) } else { blend(pal.accent, pal.card, 0.02) };
                let panel_border = if pal.dark { rgb(55, 73, 96) } else { pal.border };
                if pal.dark {
                    let base = rgb(31, 46, 62);
                    round_rect_fill(mem, &panel, 12, base, Some(panel_border));
                    // Translucent atmospheric light inside the glass table (computed
                    // per pixel so overlapping glows blend without seams).
                    let rows_top = th_top + TBL_HDR_H;
                    let pw = (panel.right - panel.left - 2).max(1) as f32;
                    let ph = (list_bot - rows_top).max(1) as f32;
                    let lights: [(f32, f32, f32, f32, u32, f32); 3] = [
                        (0.38, 0.34, 0.58, 0.38, rgb(120, 150, 200), 0.24),
                        (0.14, 0.02, 0.40, 0.26, rgb(45, 212, 191), 0.14),
                        (0.70, 0.78, 0.50, 0.28, rgb(129, 140, 248), 0.15),
                    ];
                    let (ptr, bw, bh) = PAINT_BUF.with(|bb| bb.get());
                    if !ptr.is_null() {
                        let l = panel.left + 1;
                        let r = panel.right - 1;
                        let t = panel.top + 1;
                        let b = panel.bottom - 1;
                        let rad = 11.0f32;
                        for y in rows_top..list_bot {
                            if y < 0 || y >= bh { continue; }
                            for x in (panel.left + 1)..panel.right {
                                if x < 0 || x >= bw { continue; }
                                let mut inside = true;
                                let near_l = x < l + rad as i32;
                                let near_r = x > r - rad as i32;
                                let near_t = y < t + rad as i32;
                                let near_b = y > b - rad as i32;
                                if near_l && near_t {
                                    let dx = (l + rad as i32 - x) as f32;
                                    let dy = (t + rad as i32 - y) as f32;
                                    inside = dx * dx + dy * dy <= (rad + 0.5).powi(2);
                                } else if near_r && near_t {
                                    let dx = (x - (r - rad as i32)) as f32;
                                    let dy = (t + rad as i32 - y) as f32;
                                    inside = dx * dx + dy * dy <= (rad + 0.5).powi(2);
                                } else if near_l && near_b {
                                    let dx = (l + rad as i32 - x) as f32;
                                    let dy = (y - (b - rad as i32)) as f32;
                                    inside = dx * dx + dy * dy <= (rad + 0.5).powi(2);
                                } else if near_r && near_b {
                                    let dx = (x - (r - rad as i32)) as f32;
                                    let dy = (y - (b - rad as i32)) as f32;
                                    inside = dx * dx + dy * dy <= (rad + 0.5).powi(2);
                                }
                                if !inside { continue; }
                                let u = (x - (panel.left + 1)) as f32 / pw;
                                let v = (y - rows_top) as f32 / ph;
                                let mut col = base;
                                for &(cx, cy, rx, ry, lc, strength) in &lights {
                                    let nx = (u - cx) / rx;
                                    let ny = (v - cy) / ry;
                                    let d2 = nx * nx + ny * ny;
                                    if d2 < 1.0 {
                                        let wgt = 1.0 - d2.sqrt();
                                        let sm = wgt * wgt * (3.0 - 2.0 * wgt);
                                        col = blend(lc, col, strength * sm);
                                    }
                                }
                                unsafe { *ptr.add((y * bw + x) as usize) = px_to_col(col); }
                            }
                        }
                    }
                } else {
                    round_grad_v(mem, &panel, 12, panel_top, pal.card, Some(panel_border));
                }
                // Tinted header band + hairline clipped to the rounded table panel.
                fill_clip_round(
                    mem, &panel, 12,
                    &RECT { left: panel.left, top: panel.top, right: panel.right, bottom: th_top + TBL_HDR_H },
                    if pal.dark { rgb(33, 47, 63) } else { pal.row_alt },
                );
                fill_clip_round(
                    mem, &panel, 12,
                    &RECT { left: panel.left, top: th_top + TBL_HDR_H - 1, right: panel.right, bottom: th_top + TBL_HDR_H },
                    if pal.dark { rgb(55, 73, 96) } else { pal.grid },
                );

                let (col_status, col_pid, col_cpu, col_ram, col_user, col_thr) = col_bounds(w);
                let hdr_label = |label: &str, c: SortCol| -> String {
                    if d.sort_col == c { format!("{} {}", label, if d.sort_desc { "▼" } else { "▲" }) } else { label.to_string() }
                };
                let hdr_base = if pal.dark { blend(pal.text, pal.dim, 0.35) } else { pal.dim };
                let hcol = |c: SortCol, idx: i32| {
                    if d.sort_col == c { pal.accent } else if d.hover == HIT_COL_BASE - idx { pal.text } else { hdr_base }
                };
                draw_text(mem, &hdr_label("Name", SortCol::Name), &RECT { left: 28, top: th_top, right: col_status - 8, bottom: th_top + TBL_HDR_H }, f_title, hcol(SortCol::Name, 0), DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                draw_text(mem, &hdr_label("Status", SortCol::Status), &RECT { left: col_status, top: th_top, right: col_pid - 8, bottom: th_top + TBL_HDR_H }, f_title, hcol(SortCol::Status, 1), DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                draw_text(mem, &hdr_label("PID", SortCol::Pid), &RECT { left: col_pid, top: th_top, right: col_cpu - 8, bottom: th_top + TBL_HDR_H }, f_title, hcol(SortCol::Pid, 2), DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
                draw_text(mem, &hdr_label("CPU", SortCol::Cpu), &RECT { left: col_cpu, top: th_top, right: col_ram - 8, bottom: th_top + TBL_HDR_H }, f_title, hcol(SortCol::Cpu, 3), DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
                draw_text(mem, &hdr_label("Memory", SortCol::Ram), &RECT { left: col_ram, top: th_top, right: col_user - 8, bottom: th_top + TBL_HDR_H }, f_title, hcol(SortCol::Ram, 4), DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
                draw_text(mem, &hdr_label("User", SortCol::User), &RECT { left: col_user, top: th_top, right: col_thr - 8, bottom: th_top + TBL_HDR_H }, f_title, hcol(SortCol::User, 5), DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                draw_text(mem, &hdr_label("Threads", SortCol::Threads), &RECT { left: col_thr, top: th_top, right: w - 24, bottom: th_top + TBL_HDR_H }, f_title, hcol(SortCol::Threads, 6), DT_SINGLELINE | DT_VCENTER | DT_RIGHT);

                let vis = ((list_bot - list_top) / ROW_H).max(1) as usize;
                let max_ram = d.procs.iter().map(|p| p.ram_mb).fold(1.0f64, f64::max);

                for (slot, (idx, p)) in d.procs.iter().enumerate().skip(d.scroll.max(0) as usize).take(vis).enumerate() {
                    let top = list_top + slot as i32 * ROW_H + 1;
                    let bot = top + ROW_H - 2;
                    let is_sel = p.pid == d.selected_pid;
                    let is_hov = d.hover == idx as i32;
                    let r_row = RECT { left: panel.left + 8, top, right: panel.right - 8, bottom: bot };
                    if slot > 0 {
                        let div_col = if pal.dark { rgb(42, 58, 78) } else { pal.grid };
                        round_rect_fill(mem, &RECT { left: panel.left + 8, top: top - 1, right: panel.right - 8, bottom: top }, 0, div_col, None);
                    }
                    if is_sel {
                        let lc = pal.row_sel;
                        let rc = blend(pal.accent, pal.row_sel, 0.12);
                        let bc = blend(pal.dim, pal.row_sel, 0.28);
                        round_grad_h(mem, &r_row, 8, lc, rc, Some(bc));
                    } else if is_hov {
                        round_rect_fill(mem, &r_row, 8, pal.row_hov, None);
                    } else if !pal.dark && slot % 2 == 1 {
                        round_rect_fill(mem, &r_row, 8, pal.row_alt, None);
                    }
                    let bar_max = 64;
                    let bar_right = col_user - 8;
                    let bar_top = bot - 5;
                    let track_col = if pal.dark { blend(pal.dim, pal.card, 0.20) } else { pal.grid };
                    round_rect_fill(mem, &RECT { left: bar_right - bar_max, top: bar_top, right: bar_right, bottom: bar_top + 3 }, 1, track_col, None);
                    let bar_w = (bar_max as f32 * (p.ram_mb / max_ram).clamp(0.0, 1.0) as f32).round() as i32;
                    if bar_w > 2 {
                        let br_r = RECT { left: bar_right - bar_w, top: bar_top, right: bar_right, bottom: bar_top + 3 };
                        if pal.dark {
                            round_grad_h(mem, &br_r, 1, pal.cpu, rgb(129, 140, 248), None);
                        } else {
                            round_rect_fill(mem, &br_r, 1, pal.accent, None);
                        }
                    }
                    let depth = if d.tree_mode { p.depth.max(0) } else { 0 };
                    let tree_x = 28 + depth * 14;
                    let (icon_x, name_x) = if d.tree_mode {
                        if p.has_kids {
                            let collapsed_now = d.collapsed.contains(&p.pid);
                            let glyph = if collapsed_now { "\u{E76C}" } else { "\u{E70D}" };
                            draw_text(mem, glyph, &RECT { left: tree_x, top, right: tree_x + 16, bottom: bot }, f_icon, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                        }
                        (tree_x + 16, tree_x + 38)
                    } else {
                        (28, 50)
                    };
                    let iy = top + (bot - top - 16) / 2;
                    if let Some(ic) = proc_small_icon(&p.name, p.pid) {
                        DrawIconEx(mem, icon_x, iy, ic, 16, 16, 0, null_mut(), DI_NORMAL);
                    } else {
                        draw_text(mem, "\u{E756}", &RECT { left: icon_x, top, right: icon_x + 16, bottom: bot }, f_icon, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                    }
                    draw_text(mem, &p.name, &RECT { left: name_x, top, right: col_status - 8, bottom: bot }, if is_sel { f_semi } else { f_body }, pal.text, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
                    let susp = d.suspended.contains(&p.pid);
                    let eco = d.efficiency.contains(&p.pid);
                    if susp || eco {
                        let label = if susp && eco { "Susp · Eco" } else if susp { "Suspended" } else { "Efficiency" };
                        let (fg, base, bbase) = if susp {
                            if pal.dark { (rgb(253, 186, 116), rgb(251, 146, 60), rgb(251, 146, 60)) } else { (rgb(161, 98, 7), rgb(251, 191, 36), rgb(217, 119, 6)) }
                        } else if pal.dark {
                            (rgb(94, 234, 212), rgb(45, 212, 191), rgb(45, 212, 191))
                        } else {
                            (rgb(15, 118, 110), rgb(45, 212, 191), rgb(13, 148, 136))
                        };
                        let tw = text_width(mem, f_title, label);
                        let pw = (tw + 16).min(col_pid - 8 - col_status);
                        let pill = RECT { left: col_status, top: top + 5, right: col_status + pw, bottom: bot - 5 };
                        let fill = blend(base, pal.card, if pal.dark { 0.20 } else { 0.16 });
                        let bd = blend(bbase, pal.card, 0.55);
                        aa_grad_v(mem, &pill, 7, fill, fill, Some(bd));
                        draw_text(mem, label, &pill, f_title, fg, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                    }
                    draw_text(mem, &format!("{}", p.pid), &RECT { left: col_pid, top, right: col_cpu - 8, bottom: bot }, f_mono, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
                    draw_text(mem, &format!("{:.1}%", p.cpu_pct), &RECT { left: col_cpu, top, right: col_ram - 8, bottom: bot }, f_mono, if p.cpu_pct >= 5.0 { if pal.dark { pal.cpu } else { pal.accent } } else { pal.dim }, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
                    draw_text(mem, &format!("{:.1} MB", p.ram_mb), &RECT { left: col_ram, top: top + 1, right: col_user - 8, bottom: bot - 5 }, f_mono, pal.text, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
                    draw_text(mem, &p.user, &RECT { left: col_user, top, right: col_thr - 8, bottom: bot }, f_body, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
                    draw_text(mem, &format!("{}", p.threads), &RECT { left: col_thr, top, right: w - 24, bottom: bot }, f_mono, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
                }

                // Thin dark rounded scrollbar thumb
                if d.procs.len() > vis {
                    let track_h = (list_bot - list_top - 8).max(20);
                    let thumb_h = ((vis as f32 / d.procs.len() as f32) * track_h as f32).round().max(24.0) as i32;
                    let max_sc = (d.procs.len() - vis).max(1) as f32;
                    let thumb_y = list_top + 4 + ((d.scroll as f32 / max_sc) * (track_h - thumb_h) as f32).round() as i32;
                    round_rect_fill(mem, &RECT { left: w - 22, top: thumb_y, right: w - 18, bottom: thumb_y + thumb_h }, 2, pal.bar_bg, None);
                }

                let sort_lbl = match d.sort_col {
                    SortCol::Name => "Sort: Name", SortCol::Status => "Sort: Status", SortCol::Pid => "Sort: PID",
                    SortCol::Cpu => "Sort: CPU", SortCol::Ram => "Sort: RAM", SortCol::User => "Sort: User",
                    SortCol::Threads => "Sort: Thr", SortCol::Handles => "Sort: Handles",
                };
                paint_footer(mem, w, h, &d, pal, f_fbtn, f_ficon, f_foot, f_icon_s, sort_lbl, FooterOpts { sort: true, tree: true, filter: Some("Filter processes…"), boost: true, end: true });
            }
        }

        if let Some(prompt_text) = d.prompt.as_ref() {
            // Dim scrim over the whole client area.
            let (ptr, bw, bh) = PAINT_BUF.with(|b| b.get());
            if !ptr.is_null() {
                let scrim = if pal.dark { rgb(6, 11, 20) } else { rgb(20, 24, 32) };
                for y in 0..bh {
                    for x in 0..bw {
                        unsafe {
                            let p = ptr.add((y * bw + x) as usize);
                            let c = px_to_col(*p);
                            *p = px_to_col(blend(scrim, c, 0.48));
                        }
                    }
                }
            }
            let (card, input, ok, admin, cancel) = prompt_rects(w, h);
            let halo = RECT { left: card.left - 8, top: card.top - 8, right: card.right + 8, bottom: card.bottom + 10 };
            aa_fill(mem, &halo, 18, if pal.dark { rgb(8, 13, 23) } else { pal.bg });
            let card_top = if pal.dark { rgb(29, 44, 62) } else { blend(pal.accent, pal.card, 0.05) };
            let card_bot = if pal.dark { rgb(20, 32, 46) } else { pal.card };
            let card_bd = if pal.dark { rgb(78, 102, 134) } else { pal.border };
            aa_grad_v(mem, &card, 12, card_top, card_bot, Some(card_bd));
            draw_text(mem, "Run new task", &RECT { left: card.left + 22, top: card.top + 12, right: card.right - 22, bottom: card.top + 38 }, f_big, pal.text, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
            draw_text(mem, "Type a program, folder, document, or command.", &RECT { left: card.left + 22, top: card.top + 40, right: card.right - 22, bottom: card.top + 58 }, f_title, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
            let input_fill = if pal.dark { rgb(15, 25, 38) } else { rgb(255, 255, 255) };
            aa_grad_v(mem, &input, 8, input_fill, input_fill, Some(pal.accent));
            let shown;
            let input_txt = if prompt_text.is_empty() {
                "e.g. notepad.exe"
            } else {
                shown = format!("{}|", prompt_text);
                shown.as_str()
            };
            draw_text(mem, input_txt, &RECT { left: input.left + 10, top: input.top, right: input.right - 10, bottom: input.bottom }, f_body, if prompt_text.is_empty() { pal.dim } else { pal.text }, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
            if !d.prompt_err.is_empty() {
                draw_text(mem, &d.prompt_err, &RECT { left: card.left + 22, top: input.bottom + 4, right: card.right - 22, bottom: card.top + 120 }, f_title, if pal.dark { rgb(248, 128, 140) } else { pal.danger }, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
            }
            // Create button (primary gradient).
            let ok_hov = d.hover == HIT_PROMPT_OK;
            if pal.dark {
                let (lc, rc) = if ok_hov { (rgb(125, 240, 252), rgb(129, 160, 255)) } else { (rgb(103, 232, 249), rgb(129, 140, 248)) };
                aa_grad_h(mem, &ok, 9, lc, rc, None);
                draw_text(mem, "Create", &ok, f_semi, rgb(10, 22, 40), DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            } else {
                aa_grad_v(mem, &ok, 8, pal.accent, pal.accent, None);
                draw_text(mem, "Create", &ok, f_semi, rgb(255, 255, 255), DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            }
            for (rect, lbl, hit) in [(&admin, "Run as admin", HIT_PROMPT_ADMIN), (&cancel, "Cancel", HIT_PROMPT_CANCEL)] {
                let hov = d.hover == hit;
                if pal.dark {
                    let (tc, bc, bd) = if hov {
                        (blend(pal.accent, pal.card, 0.30), blend(pal.accent, pal.card, 0.18), blend(pal.accent, pal.card, 0.70))
                    } else {
                        (rgb(38, 52, 69), rgb(28, 40, 55), rgb(56, 74, 98))
                    };
                    aa_grad_v(mem, rect, 9, tc, bc, Some(bd));
                    draw_text(mem, lbl, rect, f_semi, pal.text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                } else {
                    aa_grad_v(mem, rect, 8, pal.card, pal.card, Some(if hov { pal.accent } else { pal.border }));
                    draw_text(mem, lbl, rect, f_semi, pal.text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                }
            }
            draw_text(mem, "Enter to run  ·  Esc to cancel", &RECT { left: card.left + 22, top: card.top + 156, right: card.right - 22, bottom: card.top + 172 }, f_title, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
        }

        if d.prio_pid != 0 {
            let (ptr, bw, bh) = PAINT_BUF.with(|b| b.get());
            if !ptr.is_null() {
                let scrim = if pal.dark { rgb(6, 11, 20) } else { rgb(20, 24, 32) };
                for y in 0..bh {
                    for x in 0..bw {
                        unsafe {
                            let p = ptr.add((y * bw + x) as usize);
                            let c = px_to_col(*p);
                            *p = px_to_col(blend(scrim, c, 0.48));
                        }
                    }
                }
            }
            let (card, rows, cancel) = priority_rects(w, h);
            let halo = RECT { left: card.left - 8, top: card.top - 8, right: card.right + 8, bottom: card.bottom + 10 };
            aa_fill(mem, &halo, 18, if pal.dark { rgb(8, 13, 23) } else { pal.bg });
            let card_top = if pal.dark { rgb(29, 44, 62) } else { blend(pal.accent, pal.card, 0.05) };
            let card_bot = if pal.dark { rgb(20, 32, 46) } else { pal.card };
            let card_bd = if pal.dark { rgb(78, 102, 134) } else { pal.border };
            aa_grad_v(mem, &card, 12, card_top, card_bot, Some(card_bd));
            draw_text(mem, "Set priority", &RECT { left: card.left + 16, top: card.top + 8, right: card.right - 16, bottom: card.top + 32 }, f_big, pal.text, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
            draw_text(mem, &format!("{}  ·  PID {}", d.prio_name, d.prio_pid), &RECT { left: card.left + 16, top: card.top + 31, right: card.right - 16, bottom: card.top + 46 }, f_title, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
            for (i, r) in rows.iter().enumerate() {
                let (class, label) = PRIORITY_LEVELS[i];
                let is_cur = d.prio_current == class;
                let hov = d.hover == HIT_PRIO_BASE - i as i32;
                let fill = if is_cur {
                    blend(pal.accent, pal.card, if pal.dark { 0.26 } else { 0.18 })
                } else if hov {
                    pal.row_hov
                } else if pal.dark {
                    rgb(24, 37, 52)
                } else {
                    pal.card
                };
                let bd = if is_cur {
                    blend(pal.accent, pal.card, 0.75)
                } else if hov {
                    blend(pal.accent, pal.card, 0.55)
                } else if pal.dark {
                    rgb(48, 64, 86)
                } else {
                    pal.border
                };
                aa_grad_v(mem, r, 8, fill, fill, Some(bd));
                draw_text(mem, label, &RECT { left: r.left + 12, top: r.top, right: r.right - 34, bottom: r.bottom }, f_semi, pal.text, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                if is_cur {
                    draw_text(mem, "\u{E73E}", &RECT { left: r.right - 34, top: r.top, right: r.right - 10, bottom: r.bottom }, f_icon, pal.accent, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                }
            }
            let hov_c = d.hover == HIT_PRIO_CANCEL;
            if pal.dark {
                let (tc, bc, bd) = if hov_c {
                    (blend(pal.accent, pal.card, 0.30), blend(pal.accent, pal.card, 0.18), blend(pal.accent, pal.card, 0.70))
                } else {
                    (rgb(38, 52, 69), rgb(28, 40, 55), rgb(56, 74, 98))
                };
                aa_grad_v(mem, &cancel, 9, tc, bc, Some(bd));
            } else {
                aa_grad_v(mem, &cancel, 8, pal.card, pal.card, Some(if hov_c { pal.accent } else { pal.border }));
            }
            draw_text(mem, "Cancel", &cancel, f_semi, pal.text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            draw_text(mem, "Esc to cancel", &RECT { left: card.left + 16, top: card.bottom - 42, right: cancel.left - 8, bottom: card.bottom - 14 }, f_title, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
        }

        if d.aff_open {
            let (ptr, bw, bh) = PAINT_BUF.with(|b| b.get());
            if !ptr.is_null() {
                let scrim = if pal.dark { rgb(6, 11, 20) } else { rgb(20, 24, 32) };
                for y in 0..bh {
                    for x in 0..bw {
                        unsafe {
                            let p = ptr.add((y * bw + x) as usize);
                            let c = px_to_col(*p);
                            *p = px_to_col(blend(scrim, c, 0.48));
                        }
                    }
                }
            }
            let n = d.cpu_count.min(64).max(1);
            let (card, chips, btns) = affinity_rects(w, h, n);
            let [b_all, b_clear, b_cancel, b_apply] = btns;
            let halo = RECT { left: card.left - 8, top: card.top - 8, right: card.right + 8, bottom: card.bottom + 10 };
            aa_fill(mem, &halo, 18, if pal.dark { rgb(8, 13, 23) } else { pal.bg });
            let card_top = if pal.dark { rgb(29, 44, 62) } else { blend(pal.accent, pal.card, 0.05) };
            let card_bot = if pal.dark { rgb(20, 32, 46) } else { pal.card };
            let card_bd = if pal.dark { rgb(78, 102, 134) } else { pal.border };
            aa_grad_v(mem, &card, 12, card_top, card_bot, Some(card_bd));
            draw_text(mem, "CPU affinity", &RECT { left: card.left + 16, top: card.top + 8, right: card.right - 16, bottom: card.top + 32 }, f_big, pal.text, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
            draw_text(mem, &format!("{}  ·  PID {}", d.aff_name, d.aff_pid), &RECT { left: card.left + 16, top: card.top + 31, right: card.right - 16, bottom: card.top + 46 }, f_title, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
            for (i, r) in chips.iter().enumerate() {
                let avail = ((d.aff_sys >> i) & 1) == 1;
                let sel = ((d.aff_mask >> i) & 1) == 1;
                let hov = d.hover == HIT_AFF_BASE - i as i32;
                let (fill, bd, tc) = if !avail {
                    (if pal.dark { rgb(20, 32, 46) } else { pal.card }, if pal.dark { rgb(38, 52, 70) } else { pal.grid }, pal.dim)
                } else if sel {
                    let f = blend(pal.accent, pal.card, if pal.dark { 0.30 } else { 0.18 });
                    (if hov { blend(pal.accent, f, 0.18) } else { f }, blend(pal.accent, pal.card, 0.78), pal.text)
                } else if hov {
                    (pal.row_hov, blend(pal.accent, pal.card, 0.45), pal.text)
                } else {
                    (if pal.dark { rgb(24, 37, 52) } else { pal.card }, if pal.dark { rgb(48, 64, 86) } else { pal.border }, pal.dim)
                };
                aa_grad_v(mem, r, 8, fill, fill, Some(bd));
                draw_text(mem, &i.to_string(), r, f_semi, tc, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            }
            for (rect, lbl, hit) in [(&b_all, "Select all", HIT_AFF_ALL), (&b_clear, "Clear", HIT_AFF_CLEAR)] {
                let hov = d.hover == hit;
                if pal.dark {
                    let (tc, bc, bd) = if hov {
                        (blend(pal.accent, pal.card, 0.30), blend(pal.accent, pal.card, 0.18), blend(pal.accent, pal.card, 0.70))
                    } else {
                        (rgb(38, 52, 69), rgb(28, 40, 55), rgb(56, 74, 98))
                    };
                    aa_grad_v(mem, rect, 9, tc, bc, Some(bd));
                } else {
                    aa_grad_v(mem, rect, 8, pal.card, pal.card, Some(if hov { pal.accent } else { pal.border }));
                }
                draw_text(mem, lbl, rect, f_semi, pal.text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            }
            let can_apply = d.aff_mask != 0;
            let hov_a = d.hover == HIT_AFF_APPLY && can_apply;
            if can_apply {
                let (t_c, b_c) = if pal.dark { (rgb(56, 189, 248), rgb(79, 70, 229)) } else { (pal.accent, blend(rgb(15, 23, 42), pal.accent, 0.18)) };
                let t_c = if hov_a { blend(rgb(255, 255, 255), t_c, 0.14) } else { t_c };
                let b_c = if hov_a { blend(rgb(255, 255, 255), b_c, 0.14) } else { b_c };
                aa_grad_v(mem, &b_apply, 9, t_c, b_c, None);
                draw_text(mem, "Apply", &b_apply, f_semi, rgb(255, 255, 255), DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            } else if pal.dark {
                aa_grad_v(mem, &b_apply, 9, rgb(38, 52, 69), rgb(28, 40, 55), Some(rgb(56, 74, 98)));
                draw_text(mem, "Apply", &b_apply, f_semi, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            } else {
                aa_grad_v(mem, &b_apply, 8, pal.card, pal.card, Some(pal.border));
                draw_text(mem, "Apply", &b_apply, f_semi, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            }
            let hov_c = d.hover == HIT_AFF_CANCEL;
            if pal.dark {
                let (tc, bc, bd) = if hov_c {
                    (blend(pal.accent, pal.card, 0.30), blend(pal.accent, pal.card, 0.18), blend(pal.accent, pal.card, 0.70))
                } else {
                    (rgb(38, 52, 69), rgb(28, 40, 55), rgb(56, 74, 98))
                };
                aa_grad_v(mem, &b_cancel, 9, tc, bc, Some(bd));
            } else {
                aa_grad_v(mem, &b_cancel, 8, pal.card, pal.card, Some(if hov_c { pal.accent } else { pal.border }));
            }
            draw_text(mem, "Cancel", &b_cancel, f_semi, pal.text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            draw_text(mem, "Esc to cancel", &RECT { left: card.left + 16, top: b_apply.top, right: b_apply.left - 8, bottom: b_apply.bottom }, f_title, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
        }

        if d.props_open {
            let (ptr, bw, bh) = PAINT_BUF.with(|b| b.get());
            if !ptr.is_null() {
                let scrim = if pal.dark { rgb(6, 11, 20) } else { rgb(20, 24, 32) };
                for y in 0..bh {
                    for x in 0..bw {
                        unsafe {
                            let p = ptr.add((y * bw + x) as usize);
                            let c = px_to_col(*p);
                            *p = px_to_col(blend(scrim, c, 0.48));
                        }
                    }
                }
            }
            let n = d.props_lines.len();
            let (card, close) = props_rects(w, h, n);
            let halo = RECT { left: card.left - 8, top: card.top - 8, right: card.right + 8, bottom: card.bottom + 10 };
            aa_fill(mem, &halo, 18, if pal.dark { rgb(8, 13, 23) } else { pal.bg });
            let card_top = if pal.dark { rgb(29, 44, 62) } else { blend(pal.accent, pal.card, 0.05) };
            let card_bot = if pal.dark { rgb(20, 32, 46) } else { pal.card };
            let card_bd = if pal.dark { rgb(78, 102, 134) } else { pal.border };
            aa_grad_v(mem, &card, 12, card_top, card_bot, Some(card_bd));
            draw_text(mem, "Properties", &RECT { left: card.left + 16, top: card.top + 8, right: card.right - 16, bottom: card.top + 32 }, f_big, pal.text, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
            draw_text(mem, &format!("{}  ·  PID {}", d.props_name, d.props_pid), &RECT { left: card.left + 16, top: card.top + 31, right: card.right - 16, bottom: card.top + 46 }, f_title, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
            for (i, (label, value)) in d.props_lines.iter().enumerate() {
                let ry = card.top + 48 + i as i32 * 26;
                draw_text(mem, label, &RECT { left: card.left + 16, top: ry, right: card.left + 98, bottom: ry + 26 }, f_title, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                draw_text(mem, value, &RECT { left: card.left + 102, top: ry, right: card.right - 16, bottom: ry + 26 }, f_body, pal.text, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
            }
            let hov = d.hover == HIT_PROPS_CLOSE;
            if pal.dark {
                let (tc, bc, bd) = if hov {
                    (blend(pal.accent, pal.card, 0.30), blend(pal.accent, pal.card, 0.18), blend(pal.accent, pal.card, 0.70))
                } else {
                    (rgb(38, 52, 69), rgb(28, 40, 55), rgb(56, 74, 98))
                };
                aa_grad_v(mem, &close, 9, tc, bc, Some(bd));
            } else {
                aa_grad_v(mem, &close, 8, pal.card, pal.card, Some(if hov { pal.accent } else { pal.border }));
            }
            draw_text(mem, "Close", &close, f_semi, pal.text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            draw_text(mem, "Esc to close", &RECT { left: card.left + 16, top: close.top, right: close.left - 8, bottom: close.bottom }, f_title, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
        }
    });

    BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
    PAINT_BUF.with(|b| b.set((null_mut(), 0, 0)));
    for f in [f_title, f_big, f_huge, f_body, f_semi, f_mono, f_icon, f_btn, f_foot, f_icon_s, f_tab, f_win, f_fbtn, f_ficon] { DeleteObject(f as HGDIOBJ); }
    SelectObject(mem, old_bmp);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mem);
    EndPaint(hwnd, &ps);
}

thread_local! {
    static CLOSE_PID: std::cell::Cell<u32> = std::cell::Cell::new(0);
}

unsafe extern "system" fn close_windows_cb(hwnd: HWND, _lparam: LPARAM) -> i32 {
    let target = CLOSE_PID.with(|c| c.get());
    if target == 0 { return 1; }
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid == target {
        PostMessageW(hwnd, WM_CLOSE, 0, 0);
    }
    1
}

unsafe fn close_windows_for_pid(pid: u32) {
    CLOSE_PID.with(|c| c.set(pid));
    EnumWindows(Some(close_windows_cb), 0);
    CLOSE_PID.with(|c| c.set(0));
}

unsafe fn end_pid(hwnd: HWND, pid: u32) {
    if pid == 0 || pid == 4 || pid == std::process::id() { return; }
    // Ask top-level windows to close gracefully first, then terminate.
    close_windows_for_pid(pid);
    std::thread::sleep(std::time::Duration::from_millis(120));
    let h = OpenProcess(PROCESS_TERMINATE, FALSE, pid);
    if !h.is_null() {
        let _ = TerminateProcess(h, 1);
        CloseHandle(h);
    }
    DATA.with(|d| {
        let mut d = d.borrow_mut();
        if d.selected_pid == pid { d.selected_pid = 0; }
        d.suspended.remove(&pid);
    });
    refresh_data(hwnd);
}

unsafe fn end_pid_tree(hwnd: HWND, root: u32) {
    if root == 0 || root == 4 || root == std::process::id() { return; }
    let mut pairs: Vec<(u32, u32)> = Vec::new();
    let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
    if snap != INVALID_HANDLE_VALUE {
        let mut pe: PROCESSENTRY32W = std::mem::zeroed();
        pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut pe) != 0 {
            loop {
                pairs.push((pe.th32ProcessID, pe.th32ParentProcessID));
                if Process32NextW(snap, &mut pe) == 0 { break; }
            }
        }
        CloseHandle(snap);
    }
    let mut order: Vec<(u32, usize)> = vec![(root, 0)];
    let mut i = 0usize;
    while i < order.len() {
        let (cur, depth) = order[i];
        i += 1;
        let kids: Vec<u32> = pairs.iter()
            .filter(|&&(pid, ppid)| ppid == cur && pid != cur && pid != 0 && pid != 4
                && !order.iter().any(|&(p, _)| p == pid))
            .map(|&(pid, _)| pid)
            .collect();
        for pid in kids { order.push((pid, depth + 1)); }
    }
    order.sort_by(|a, b| b.1.cmp(&a.1));
    close_windows_for_pid(root);
    std::thread::sleep(std::time::Duration::from_millis(100));
    let killed: Vec<u32> = order.iter().map(|&(p, _)| p).collect();
    for pid in &killed {
        if *pid == 0 || *pid == 4 || *pid == std::process::id() { continue; }
        let h = OpenProcess(PROCESS_TERMINATE, FALSE, *pid);
        if !h.is_null() {
            let _ = TerminateProcess(h, 1);
            CloseHandle(h);
        }
    }
    DATA.with(|d| {
        let mut d = d.borrow_mut();
        if killed.contains(&d.selected_pid) { d.selected_pid = 0; }
        for pid in killed { d.suspended.remove(&pid); }
    });
    refresh_data(hwnd);
}

const PROCESS_SUSPEND_RESUME: u32 = 0x0800;

unsafe fn set_process_suspended(pid: u32, suspend: bool) -> bool {
    if pid == 0 || pid == 4 { return false; }
    let ntdll = GetModuleHandleW(wide("ntdll.dll").as_ptr());
    if ntdll.is_null() { return false; }
    let name: &[u8] = if suspend { b"NtSuspendProcess\0" } else { b"NtResumeProcess\0" };
    let proc = GetProcAddress(ntdll, name.as_ptr());
    if proc.is_none() { return false; }
    let f: unsafe extern "system" fn(HANDLE) -> i32 = std::mem::transmute(proc.unwrap());
    let h = OpenProcess(PROCESS_SUSPEND_RESUME, FALSE, pid);
    if h.is_null() { return false; }
    let status = f(h);
    CloseHandle(h);
    status == 0
}

const PROCESS_SET_INFORMATION: u32 = 0x0200;

const PRIORITY_LEVELS: [(u32, &str); 6] = [
    (IDLE_PRIORITY_CLASS, "Idle (low)"),
    (BELOW_NORMAL_PRIORITY_CLASS, "Below normal"),
    (NORMAL_PRIORITY_CLASS, "Normal"),
    (ABOVE_NORMAL_PRIORITY_CLASS, "Above normal"),
    (HIGH_PRIORITY_CLASS, "High"),
    (REALTIME_PRIORITY_CLASS, "Realtime"),
];

unsafe fn get_process_priority(pid: u32) -> u32 {
    let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
    if h.is_null() { return NORMAL_PRIORITY_CLASS; }
    let c = GetPriorityClass(h);
    CloseHandle(h);
    if c == 0 { NORMAL_PRIORITY_CLASS } else { c }
}

unsafe fn set_process_efficiency(pid: u32, enable: bool) -> bool {
    if pid == 0 || pid == 4 { return false; }
    let h = OpenProcess(PROCESS_SET_INFORMATION, FALSE, pid);
    if h.is_null() { return false; }
    let st = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: if enable { PROCESS_POWER_THROTTLING_EXECUTION_SPEED } else { 0 },
    };
    let ok = SetProcessInformation(
        h,
        ProcessPowerThrottling,
        &st as *const PROCESS_POWER_THROTTLING_STATE as *const core::ffi::c_void,
        std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
    ) != 0;
    CloseHandle(h);
    ok
}

fn priority_rects(w: i32, h: i32) -> (RECT, [RECT; 6], RECT) {
    let cw = (w - 120).clamp(340, 420);
    let ch = 48 + 6 * 36 + 46;
    let left = (w - cw) / 2;
    let top = (h - ch) / 2;
    let card = RECT { left, top, right: left + cw, bottom: top + ch };
    let mut rows: [RECT; 6] = [RECT { left: 0, top: 0, right: 0, bottom: 0 }; 6];
    for (i, r) in rows.iter_mut().enumerate() {
        let ry = top + 48 + i as i32 * 36;
        *r = RECT { left: left + 16, top: ry, right: left + cw - 16, bottom: ry + 32 };
    }
    let cancel = RECT { left: left + cw - 16 - 88, top: top + ch - 44, right: left + cw - 16, bottom: top + ch - 12 };
    (card, rows, cancel)
}

fn priority_hit(w: i32, h: i32, x: i32, y: i32) -> i32 {
    let (_card, rows, cancel) = priority_rects(w, h);
    for (i, r) in rows.iter().enumerate() {
        if pt_in(r, x, y) { return HIT_PRIO_BASE - i as i32; }
    }
    if pt_in(&cancel, x, y) { HIT_PRIO_CANCEL } else { HIT_NONE }
}

unsafe fn open_priority_picker(hwnd: HWND, pid: u32, name: String) {
    let cur = get_process_priority(pid);
    DATA.with(|d| {
        let mut d = d.borrow_mut();
        d.prompt = None;
        d.filter_focused = false;
        d.aff_open = false;
        d.aff_name.clear();
        d.props_open = false;
        d.props_name.clear();
        d.props_lines.clear();
        d.prio_pid = pid;
        d.prio_name = name;
        d.prio_current = cur;
    });
    SetFocus(hwnd);
    InvalidateRect(hwnd, null_mut(), FALSE);
}

unsafe fn apply_priority(hwnd: HWND, pid: u32, class: u32) {
    let h = OpenProcess(PROCESS_SET_INFORMATION, FALSE, pid);
    if !h.is_null() {
        let _ = SetPriorityClass(h, class);
        CloseHandle(h);
    }
    DATA.with(|d| { let mut d = d.borrow_mut(); d.prio_pid = 0; d.prio_name.clear(); });
    InvalidateRect(hwnd, null_mut(), FALSE);
}

unsafe fn query_process_affinity(pid: u32) -> (u64, u64) {
    let h = OpenProcess(PROCESS_QUERY_INFORMATION, FALSE, pid);
    if h.is_null() { return (0, 0); }
    let mut pm: usize = 0;
    let mut sm: usize = 0;
    let ok = GetProcessAffinityMask(h, &mut pm, &mut sm);
    CloseHandle(h);
    if ok == 0 { return (0, 0); }
    (pm as u64, sm as u64)
}

unsafe fn system_affinity_mask() -> u64 {
    let mut pm: usize = 0;
    let mut sm: usize = 0;
    if GetProcessAffinityMask(GetCurrentProcess(), &mut pm, &mut sm) != 0 { sm as u64 } else { 0 }
}

fn affinity_rects(w: i32, h: i32, n: usize) -> (RECT, Vec<RECT>, [RECT; 4]) {
    let cols = 8usize;
    let rows = ((n + cols - 1) / cols).max(1) as i32;
    let cw = (w - 120).clamp(340, 420);
    let ch = 48 + rows * 40 + 94;
    let left = (w - cw) / 2;
    let top = (h - ch) / 2;
    let card = RECT { left, top, right: left + cw, bottom: top + ch };
    let gap = 8;
    let chip_w = ((cw - 32 - (cols as i32 - 1) * gap) / cols as i32).max(24);
    let grid_w = cols as i32 * chip_w + (cols as i32 - 1) * gap;
    let gx = left + (cw - grid_w) / 2;
    let gy = top + 48;
    let mut chips = Vec::with_capacity(n);
    for i in 0..n {
        let c = (i % cols) as i32;
        let r = (i / cols) as i32;
        let x = gx + c * (chip_w + gap);
        let y = gy + r * 40;
        chips.push(RECT { left: x, top: y, right: x + chip_w, bottom: y + 32 });
    }
    let tool_top = gy + rows * 40 - 8 + 14;
    let b_all = RECT { left: left + 16, top: tool_top, right: left + 16 + 84, bottom: tool_top + 30 };
    let b_clear = RECT { left: left + 16 + 92, top: tool_top, right: left + 16 + 92 + 72, bottom: tool_top + 30 };
    let bot = top + ch - 12;
    let b_cancel = RECT { left: left + cw - 16 - 88, top: bot - 32, right: left + cw - 16, bottom: bot };
    let b_apply = RECT { left: b_cancel.left - 10 - 88, top: bot - 32, right: b_cancel.left - 10, bottom: bot };
    (card, chips, [b_all, b_clear, b_cancel, b_apply])
}

fn affinity_hit(w: i32, h: i32, x: i32, y: i32, n: usize, sys: u64) -> i32 {
    let (_card, chips, btns) = affinity_rects(w, h, n);
    for (i, r) in chips.iter().enumerate() {
        if ((sys >> i) & 1) == 1 && pt_in(r, x, y) { return HIT_AFF_BASE - i as i32; }
    }
    let [b_all, b_clear, b_cancel, b_apply] = btns;
    if pt_in(&b_all, x, y) { return HIT_AFF_ALL; }
    if pt_in(&b_clear, x, y) { return HIT_AFF_CLEAR; }
    if pt_in(&b_cancel, x, y) { return HIT_AFF_CANCEL; }
    if pt_in(&b_apply, x, y) { return HIT_AFF_APPLY; }
    HIT_NONE
}

unsafe fn open_affinity_picker(hwnd: HWND, pid: u32, name: String) {
    let (proc_mask, sys_mask) = query_process_affinity(pid);
    let n = DATA.with(|d| d.borrow().cpu_count.min(64).max(1));
    let nmask: u64 = if n >= 64 { u64::MAX } else { (1u64 << n) - 1 };
    let mut sys = sys_mask;
    if sys == 0 { sys = system_affinity_mask(); }
    if sys == 0 { sys = nmask; }
    sys &= nmask;
    let mut sel = proc_mask & sys;
    if sel == 0 { sel = sys; }
    DATA.with(|d| {
        let mut d = d.borrow_mut();
        d.prompt = None;
        d.prompt_err.clear();
        d.filter_focused = false;
        d.prio_pid = 0;
        d.prio_name.clear();
        d.props_open = false;
        d.props_name.clear();
        d.props_lines.clear();
        d.aff_open = true;
        d.aff_pid = pid;
        d.aff_name = name;
        d.aff_mask = sel;
        d.aff_sys = sys;
    });
    SetFocus(hwnd);
    InvalidateRect(hwnd, null_mut(), FALSE);
}

unsafe fn apply_affinity(hwnd: HWND, pid: u32, mask: u64) {
    if mask == 0 { return; }
    let h = OpenProcess(PROCESS_SET_INFORMATION, FALSE, pid);
    if !h.is_null() {
        let _ = SetProcessAffinityMask(h, mask as usize);
        CloseHandle(h);
    }
    DATA.with(|d| {
        let mut d = d.borrow_mut();
        d.aff_open = false;
        d.aff_name.clear();
    });
    InvalidateRect(hwnd, null_mut(), FALSE);
}

fn priority_label(class: u32) -> &'static str {
    for &(c, l) in PRIORITY_LEVELS.iter() {
        if c == class { return l; }
    }
    "Normal"
}

unsafe fn process_start_time(pid: u32) -> Option<String> {
    let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
    if h.is_null() { return None; }
    let (mut c, mut e, mut k, mut u) = (
        std::mem::zeroed(),
        std::mem::zeroed(),
        std::mem::zeroed(),
        std::mem::zeroed(),
    );
    let ok = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u);
    CloseHandle(h);
    if ok == 0 { return None; }
    let _ = (e, k, u);
    let mut local: FILETIME = std::mem::zeroed();
    let mut st: SYSTEMTIME = std::mem::zeroed();
    if FileTimeToLocalFileTime(&c, &mut local) == 0 { return None; }
    if FileTimeToSystemTime(&local, &mut st) == 0 { return None; }
    Some(format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    ))
}

fn props_rects(w: i32, h: i32, n: usize) -> (RECT, RECT) {
    let cw = (w - 140).clamp(400, 480);
    let ch = 48 + n as i32 * 26 + 14 + 32 + 12;
    let left = (w - cw) / 2;
    let top = (h - ch) / 2;
    let card = RECT { left, top, right: left + cw, bottom: top + ch };
    let close = RECT { left: left + cw - 16 - 88, top: top + ch - 12 - 32, right: left + cw - 16, bottom: top + ch - 12 };
    (card, close)
}

fn props_hit(w: i32, h: i32, x: i32, y: i32, n: usize) -> i32 {
    let (_card, close) = props_rects(w, h, n);
    if pt_in(&close, x, y) { HIT_PROPS_CLOSE } else { HIT_NONE }
}

unsafe fn open_props_modal(hwnd: HWND, pid: u32, name: String) {
    let (cpu_pct, ram_mb, threads) = DATA.with(|d| {
        let d = d.borrow();
        d.procs.iter().find(|p| p.pid == pid).map(|p| (p.cpu_pct, p.ram_mb, p.threads)).unwrap_or((0.0, 0.0, 0))
    });
    let (proc_aff, _sys_aff) = query_process_affinity(pid);
    let path = proc_image_path(pid).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| "Unavailable".to_string());
    let prio = priority_label(get_process_priority(pid));
    let handles = {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
        if h.is_null() {
            None
        } else {
            let mut cnt: u32 = 0;
            let ok = GetProcessHandleCount(h, &mut cnt);
            CloseHandle(h);
            if ok != 0 { Some(cnt) } else { None }
        }
    };
    let start = process_start_time(pid).unwrap_or_else(|| "Unavailable".to_string());
    let (suspended, efficiency, total_cores) = DATA.with(|d| {
        let d = d.borrow();
        (d.suspended.contains(&pid), d.efficiency.contains(&pid), d.cpu_count)
    });
    let mut status_parts: Vec<&str> = Vec::new();
    if suspended { status_parts.push("Suspended"); }
    if efficiency { status_parts.push("Efficiency mode"); }
    let status = if status_parts.is_empty() { "Running".to_string() } else { status_parts.join(", ") };
    let aff_label = if proc_aff == 0 { "Unavailable".to_string() } else { format!("{} of {} cores", proc_aff.count_ones(), total_cores) };
    let mem_label = if ram_mb >= 1024.0 { format!("{:.2} GB", ram_mb / 1024.0) } else { format!("{:.1} MB", ram_mb) };
    let lines: Vec<(String, String)> = vec![
        ("Name".to_string(), name.clone()),
        ("PID".to_string(), pid.to_string()),
        ("Path".to_string(), path),
        ("Status".to_string(), status),
        ("Priority".to_string(), prio.to_string()),
        ("CPU".to_string(), format!("{:.1}%", cpu_pct)),
        ("Memory".to_string(), mem_label),
        ("Threads".to_string(), threads.to_string()),
        ("Handles".to_string(), handles.map(|c| c.to_string()).unwrap_or_else(|| "Unavailable".to_string())),
        ("Affinity".to_string(), aff_label),
        ("Started".to_string(), start),
    ];
    DATA.with(|d| {
        let mut d = d.borrow_mut();
        d.prompt = None;
        d.prompt_err.clear();
        d.filter_focused = false;
        d.prio_pid = 0;
        d.prio_name.clear();
        d.aff_open = false;
        d.aff_name.clear();
        d.props_open = true;
        d.props_pid = pid;
        d.props_name = name;
        d.props_lines = lines;
    });
    SetFocus(hwnd);
    InvalidateRect(hwnd, null_mut(), FALSE);
}

unsafe fn open_run_prompt(hwnd: HWND) {
    DATA.with(|d| {
        let mut d = d.borrow_mut();
        d.view = ViewMode::Processes;
        d.filter_focused = false;
        d.prio_pid = 0;
        d.prio_name.clear();
        d.aff_open = false;
        d.aff_name.clear();
        d.props_open = false;
        d.props_name.clear();
        d.props_lines.clear();
        d.prompt = Some(String::new());
        d.prompt_err.clear();
    });
    SetFocus(hwnd);
    InvalidateRect(hwnd, null_mut(), FALSE);
}

unsafe fn run_new_task(hwnd: HWND, admin: bool) {
    let cmd = DATA.with(|d| d.borrow().prompt.clone().unwrap_or_default().trim().to_string());
    if cmd.is_empty() {
        DATA.with(|d| d.borrow_mut().prompt_err = "Type a program, folder, document, or command.".to_string());
        InvalidateRect(hwnd, null_mut(), FALSE);
        return;
    }
    let verb = if admin { "runas" } else { "open" };
    let r = ShellExecuteW(null_mut(), wide(verb).as_ptr(), wide(&cmd).as_ptr(), null_mut(), null_mut(), SW_SHOWNORMAL);
    if (r as isize) > 32 {
        DATA.with(|d| { let mut d = d.borrow_mut(); d.prompt = None; d.prompt_err.clear(); });
    } else {
        DATA.with(|d| d.borrow_mut().prompt_err = format!("Couldn't run \"{}\" (error {}).", cmd, r as isize));
    }
    InvalidateRect(hwnd, null_mut(), FALSE);
}

fn prompt_rects(w: i32, h: i32) -> (RECT, RECT, RECT, RECT, RECT) {
    let cw = (w - 80).clamp(360, 600);
    let ch = 178;
    let left = (w - cw) / 2;
    let top = (h - ch) / 2;
    let card = RECT { left, top, right: left + cw, bottom: top + ch };
    let input = RECT { left: left + 22, top: top + 68, right: left + cw - 22, bottom: top + 102 };
    let by = top + 120;
    let cancel = RECT { left: left + cw - 22 - 88, top: by, right: left + cw - 22, bottom: by + 34 };
    let admin = RECT { left: cancel.left - 12 - 118, top: by, right: cancel.left - 12, bottom: by + 34 };
    let ok = RECT { left: admin.left - 10 - 88, top: by, right: admin.left - 10, bottom: by + 34 };
    (card, input, ok, admin, cancel)
}

fn prompt_hit(w: i32, h: i32, x: i32, y: i32) -> i32 {
    let (_card, _input, ok, admin, cancel) = prompt_rects(w, h);
    if pt_in(&ok, x, y) { HIT_PROMPT_OK }
    else if pt_in(&admin, x, y) { HIT_PROMPT_ADMIN }
    else if pt_in(&cancel, x, y) { HIT_PROMPT_CANCEL }
    else { HIT_NONE }
}

unsafe fn nudge_selection(hwnd: HWND, vk: u16) {
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let vis = ((rc.bottom - FOOTER_H - HDR_H - TBL_HDR_H) / ROW_H).max(1);
    let changed = DATA.with(|d| {
        let mut d = d.borrow_mut();
        if !matches!(d.view, ViewMode::Processes | ViewMode::Details) || d.procs.is_empty() { return false; }
        let len = d.procs.len() as i32;
        let cur = d.procs.iter().position(|p| p.pid == d.selected_pid).unwrap_or(0) as i32;
        let next = match vk {
            0x26 => (cur - 1).clamp(0, len - 1),
            0x28 => (cur + 1).clamp(0, len - 1),
            0x21 => (cur - vis).clamp(0, len - 1),
            0x22 => (cur + vis).clamp(0, len - 1),
            0x24 => 0,
            0x23 => len - 1,
            _ => cur,
        };
        if let Some(p) = d.procs.get(next as usize) { d.selected_pid = p.pid; }
        if next < d.scroll { d.scroll = next; }
        else if next >= d.scroll + vis { d.scroll = next - vis + 1; }
        let max_s = (len - vis).max(0);
        d.scroll = d.scroll.clamp(0, max_s);
        true
    });
    if changed { InvalidateRect(hwnd, null_mut(), FALSE); }
}

#[derive(Clone, Copy)]
struct Prefs {
    rect: Option<(i32, i32, i32, i32)>,
    maximized: bool,
    top: bool,
    sort_col: SortCol,
    sort_desc: bool,
    tree: bool,
}

fn sort_col_from_key(s: &str) -> Option<SortCol> {
    match s {
        "name" => Some(SortCol::Name),
        "status" => Some(SortCol::Status),
        "pid" => Some(SortCol::Pid),
        "cpu" => Some(SortCol::Cpu),
        "ram" => Some(SortCol::Ram),
        "user" => Some(SortCol::User),
        "threads" => Some(SortCol::Threads),
        "handles" => Some(SortCol::Handles),
        _ => None,
    }
}

fn sort_col_key(c: SortCol) -> &'static str {
    match c {
        SortCol::Name => "name",
        SortCol::Status => "status",
        SortCol::Pid => "pid",
        SortCol::Cpu => "cpu",
        SortCol::Ram => "ram",
        SortCol::User => "user",
        SortCol::Threads => "threads",
        SortCol::Handles => "handles",
    }
}

fn taskmgr_prefs_path() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(base).join("winrust-taskbar").join("taskmgr.txt")
}

fn load_prefs() -> Prefs {
    let mut p = Prefs { rect: None, maximized: false, top: false, sort_col: SortCol::Ram, sort_desc: true, tree: false };
    let Ok(text) = std::fs::read_to_string(taskmgr_prefs_path()) else { return p; };
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue; };
        let v = v.trim();
        match k.trim() {
            "rect" => {
                let nums: Vec<i32> = v.split(',').filter_map(|s| s.trim().parse().ok()).collect();
                if nums.len() == 4 {
                    let (x, y, w, h) = (nums[0], nums[1], nums[2], nums[3]);
                    unsafe {
                        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
                        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
                        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
                        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
                        if w >= 720 && h >= 460 && w <= 8000 && h <= 4000
                            && x < vx + vw - 120 && x + w > vx + 120
                            && y < vy + vh - 80 && y + 90 > vy + 20
                        {
                            p.rect = Some((x, y, w, h));
                        }
                    }
                }
            }
            "maximized" => p.maximized = v == "1",
            "top" => p.top = v == "1",
            "sort" => if let Some(c) = sort_col_from_key(v) { p.sort_col = c; },
            "desc" => p.sort_desc = v == "1",
            "tree" => p.tree = v == "1",
            _ => {}
        }
    }
    p
}

unsafe fn save_prefs(hwnd: HWND) {
    let mut wp: WINDOWPLACEMENT = std::mem::zeroed();
    wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
    if GetWindowPlacement(hwnd, &mut wp) == 0 { return; }
    let r = wp.rcNormalPosition;
    let maximized = wp.showCmd == SW_SHOWMAXIMIZED as u32;
    let (top, sort, desc, tree) = DATA.with(|d| { let d = d.borrow(); (d.always_on_top, sort_col_key(d.sort_col), d.sort_desc, d.tree_mode) });
    let text = format!(
        "rect={},{},{},{}\nmaximized={}\ntop={}\nsort={}\ndesc={}\ntree={}\n",
        r.left, r.top, r.right - r.left, r.bottom - r.top,
        if maximized { 1 } else { 0 }, if top { 1 } else { 0 }, sort, if desc { 1 } else { 0 }, if tree { 1 } else { 0 },
    );
    let path = taskmgr_prefs_path();
    if let Some(dir) = path.parent() { let _ = std::fs::create_dir_all(dir); }
    let _ = std::fs::write(path, text);
}

unsafe fn make_ferrum_icon(size: i32) -> HICON {
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = size;
    bmi.bmiHeader.biHeight = -size;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;
    let mut bits: *mut core::ffi::c_void = null_mut();
    let bmp = CreateDIBSection(null_mut(), &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if bmp.is_null() || bits.is_null() { return null_mut(); }
    let px = bits as *mut u32;
    let s = size as f32;
    let rad = s * 0.26;
    let stroke_half = (s * 0.045).max(0.65);
    let norm: [(f32, f32); 7] = [(0.14, 0.56), (0.33, 0.56), (0.42, 0.27), (0.53, 0.79), (0.62, 0.42), (0.70, 0.56), (0.86, 0.56)];
    let pts: Vec<(f32, f32)> = norm.iter().map(|&(x, y)| (x * s, y * s)).collect();
    const SS: i32 = 4;
    let c0 = (56.0f32, 189.0f32, 248.0f32);
    let c1 = (129.0f32, 140.0f32, 248.0f32);
    for y in 0..size {
        for x in 0..size {
            let mut ar = 0.0f32;
            let mut ag = 0.0f32;
            let mut ab = 0.0f32;
            let mut hits = 0u32;
            for sy in 0..SS {
                let fy = y as f32 + (sy as f32 + 0.5) / SS as f32;
                for sx in 0..SS {
                    let fx = x as f32 + (sx as f32 + 0.5) / SS as f32;
                    let mut inside = fx >= 0.0 && fx <= s && fy >= 0.0 && fy <= s;
                    if inside {
                        let cx = if fx < rad { rad } else if fx > s - rad { s - rad } else { fx };
                        let cy = if fy < rad { rad } else if fy > s - rad { s - rad } else { fy };
                        let dx = fx - cx;
                        let dy = fy - cy;
                        if dx * dx + dy * dy > rad * rad { inside = false; }
                    }
                    if !inside { continue; }
                    let t = ((fx + fy) / (2.0 * s)).clamp(0.0, 1.0);
                    let mut r = c0.0 + (c1.0 - c0.0) * t;
                    let mut g = c0.1 + (c1.1 - c0.1) * t;
                    let mut b = c0.2 + (c1.2 - c0.2) * t;
                    let mut dmin = f32::MAX;
                    for w in pts.windows(2) {
                        let (ax, ay) = w[0];
                        let (bx, by) = w[1];
                        let vx = bx - ax;
                        let vy = by - ay;
                        let wx = fx - ax;
                        let wy = fy - ay;
                        let tt = ((wx * vx + wy * vy) / (vx * vx + vy * vy).max(1e-6)).clamp(0.0, 1.0);
                        let ddx = fx - (ax + vx * tt);
                        let ddy = fy - (ay + vy * tt);
                        let d = (ddx * ddx + ddy * ddy).sqrt();
                        if d < dmin { dmin = d; }
                    }
                    let cov = (stroke_half + 0.5 - dmin).clamp(0.0, 1.0);
                    if cov > 0.0 {
                        r += (245.0 - r) * cov;
                        g += (250.0 - g) * cov;
                        b += (255.0 - b) * cov;
                    }
                    ar += r;
                    ag += g;
                    ab += b;
                    hits += 1;
                }
            }
            let val = if hits == 0 {
                0u32
            } else {
                let r = (ar / hits as f32).clamp(0.0, 255.0) as u32;
                let g = (ag / hits as f32).clamp(0.0, 255.0) as u32;
                let b = (ab / hits as f32).clamp(0.0, 255.0) as u32;
                let a = ((hits as f32 / (SS * SS) as f32) * 255.0).round() as u32;
                b | (g << 8) | (r << 16) | (a << 24)
            };
            unsafe { *px.add((y * size + x) as usize) = val; }
        }
    }
    let mask_bits = vec![0u8; (size as usize) * 4 + 8];
    let mask = CreateBitmap(size, size, 1, 1, mask_bits.as_ptr() as *const core::ffi::c_void);
    let ii = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: bmp };
    let icon = CreateIconIndirect(&ii);
    DeleteObject(bmp as HGDIOBJ);
    DeleteObject(mask as HGDIOBJ);
    icon
}

unsafe fn show_list_menu(hwnd: HWND) {
    let menu = CreatePopupMenu();
    if menu.is_null() { return; }
    AppendMenuW(menu, MF_STRING, CMD_NEW_TASK, wide("Run new task…").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(menu, MF_STRING, CMD_REFRESH_MENU, wide("Refresh").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_BOOST_MENU, wide("Boost RAM").as_ptr());
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    match menu::track_popup_menu(hwnd, menu, pt.x, pt.y) {
        CMD_NEW_TASK => open_run_prompt(hwnd),
        CMD_REFRESH_MENU => refresh_data(hwnd),
        CMD_BOOST_MENU => boost_ram(hwnd),
        _ => {}
    }
}

unsafe fn show_process_menu(hwnd: HWND, pid: u32, name: String) {
    let menu = CreatePopupMenu();
    if menu.is_null() { return; }
    AppendMenuW(menu, MF_STRING, CMD_END, wide("End task").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_END_TREE, wide("End task tree").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_RESTART, wide("Restart process").as_ptr());
    let is_susp = DATA.with(|d| d.borrow().suspended.contains(&pid));
    if is_susp {
        AppendMenuW(menu, MF_STRING, CMD_RESUME, wide("Resume process").as_ptr());
    } else {
        AppendMenuW(menu, MF_STRING, CMD_SUSPEND, wide("Suspend process").as_ptr());
    }
    AppendMenuW(menu, MF_STRING, CMD_PRIORITY, wide("Set priority…").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_AFFINITY, wide("Set affinity…").as_ptr());
    let eco_on = DATA.with(|d| d.borrow().efficiency.contains(&pid));
    if eco_on {
        AppendMenuW(menu, MF_STRING, CMD_EFF_OFF, wide("Disable efficiency mode").as_ptr());
    } else {
        AppendMenuW(menu, MF_STRING, CMD_EFF_ON, wide("Enable efficiency mode").as_ptr());
    }
    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(menu, MF_STRING, CMD_OPEN_LOC, wide("Open file location").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_COPY_NAME, wide("Copy name").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_COPY_PATH, wide("Copy full path").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_COPY_PID, wide("Copy PID").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(menu, MF_STRING, CMD_SEARCH, wide("Search online").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(menu, MF_STRING, CMD_NEW_TASK, wide("Run new task…").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(menu, MF_STRING, CMD_PROPS, wide("Properties").as_ptr());

    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    let cmd = menu::track_popup_menu(hwnd, menu, pt.x, pt.y);

    match cmd {
        CMD_END => end_pid(hwnd, pid),
        CMD_END_TREE => end_pid_tree(hwnd, pid),
        CMD_SUSPEND => {
            if set_process_suspended(pid, true) {
                DATA.with(|d| { d.borrow_mut().suspended.insert(pid); });
            }
            InvalidateRect(hwnd, null_mut(), FALSE);
        }
        CMD_RESUME => {
            if set_process_suspended(pid, false) {
                DATA.with(|d| { d.borrow_mut().suspended.remove(&pid); });
            }
            InvalidateRect(hwnd, null_mut(), FALSE);
        }
        CMD_NEW_TASK => open_run_prompt(hwnd),
        CMD_PRIORITY => open_priority_picker(hwnd, pid, name.clone()),
        CMD_AFFINITY => open_affinity_picker(hwnd, pid, name.clone()),
        CMD_PROPS => open_props_modal(hwnd, pid, name.clone()),
        CMD_EFF_ON => {
            if set_process_efficiency(pid, true) {
                DATA.with(|d| { d.borrow_mut().efficiency.insert(pid); });
            }
            InvalidateRect(hwnd, null_mut(), FALSE);
        }
        CMD_EFF_OFF => {
            if set_process_efficiency(pid, false) {
                DATA.with(|d| { d.borrow_mut().efficiency.remove(&pid); });
            }
            InvalidateRect(hwnd, null_mut(), FALSE);
        }
        CMD_COPY_PATH => {
            if let Some(exe) = proc_image_path(pid) {
                copy_to_clipboard(&exe.to_string_lossy());
            }
        }
        CMD_RESTART => {
            if let Some(exe) = proc_image_path(pid) {
                end_pid(hwnd, pid);
                let _ = ShellExecuteW(null_mut(), wide("open").as_ptr(), wide(&exe.to_string_lossy()).as_ptr(), null_mut(), null_mut(), SW_SHOWNORMAL);
            }
        }
        CMD_OPEN_LOC => {
            if let Some(exe) = proc_image_path(pid) {
                let dir = exe.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("C:\\"));
                if let Some(fe) = std::env::current_exe()
                    .ok()
                    .and_then(|p| p.parent().map(|d| d.join("winrust-explorer.exe")))
                    .filter(|p| p.exists())
                {
                    let _ = std::process::Command::new(fe).arg(dir).spawn();
                } else {
                    let args = format!("/select,\"{}\"", exe.to_string_lossy());
                    let _ = ShellExecuteW(null_mut(), wide("open").as_ptr(), wide("explorer.exe").as_ptr(), wide(&args).as_ptr(), null_mut(), SW_SHOWNORMAL);
                }
            }
        }
        CMD_COPY_NAME => copy_to_clipboard(&name),
        CMD_COPY_PID => copy_to_clipboard(&pid.to_string()),
        CMD_SEARCH => {
            let url = format!("https://www.bing.com/search?q={}", name.replace(' ', "+"));
            let _ = ShellExecuteW(null_mut(), wide("open").as_ptr(), wide(&url).as_ptr(), null_mut(), null_mut(), SW_SHOWNORMAL);
        }
        _ => {}
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_NCACTIVATE => 1,
        WM_NCCALCSIZE => {
            if wparam != 0 {
                // Borderless custom titlebar; keep DWM rounded corners/shadow and inset when maximized.
                if IsZoomed(hwnd) != 0 {
                    let params = lparam as *mut NCCALCSIZE_PARAMS;
                    if !params.is_null() {
                        let pad = GetSystemMetrics(SM_CXFRAME) + GetSystemMetrics(SM_CXPADDEDBORDER);
                        (*params).rgrc[0].left += pad;
                        (*params).rgrc[0].top += pad;
                        (*params).rgrc[0].right -= pad;
                        (*params).rgrc[0].bottom -= pad;
                    }
                }
                0
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_NCHITTEST => {
            let mut wr: RECT = std::mem::zeroed();
            GetWindowRect(hwnd, &mut wr);
            let sx = (lparam & 0xFFFF) as i16 as i32;
            let sy = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let lx = sx - wr.left;
            let ly = sy - wr.top;
            let w = wr.right - wr.left;
            let h = wr.bottom - wr.top;
            let b = 6;
            if IsZoomed(hwnd) == 0 {
                let left = lx < b;
                let right = lx >= w - b;
                let top = ly < b;
                let bot = ly >= h - b;
                if top && left { return HTTOPLEFT as LRESULT; }
                if top && right { return HTTOPRIGHT as LRESULT; }
                if bot && left { return HTBOTTOMLEFT as LRESULT; }
                if bot && right { return HTBOTTOMRIGHT as LRESULT; }
                if left { return HTLEFT as LRESULT; }
                if right { return HTRIGHT as LRESULT; }
                if top { return HTTOP as LRESULT; }
                if bot { return HTBOTTOM as LRESULT; }
            }
            if ly >= 0 && ly < TITLE_H {
                let tr = title_rects(w);
                if !pt_in(&tr.tabs, lx, ly) && !pt_in(&tr.min, lx, ly) && !pt_in(&tr.max, lx, ly) && !pt_in(&tr.close, lx, ly) {
                    return HTCAPTION as LRESULT;
                }
            }
            HTCLIENT as LRESULT
        }
        WM_GETMINMAXINFO => {
            let mmi = lparam as *mut MINMAXINFO;
            if !mmi.is_null() {
                (*mmi).ptMinTrackSize.x = 860;
                (*mmi).ptMinTrackSize.y = 480;
            }
            0
        }
        WM_CREATE => {
            APP_ICON.with(|i| {
                let mut i = i.borrow_mut();
                if i.is_null() { *i = make_ferrum_icon(20); }
            });
            apply_theme(hwnd);
            let cpu = read_cpu_name();
            let gpu = read_gpu_name();
            let st = load_startup_items();
            let prefs = load_prefs();
            DATA.with(|d| {
                let mut d = d.borrow_mut();
                d.cpu_name = cpu;
                d.gpu_name = gpu;
                d.startup = st;
                d.sort_col = prefs.sort_col;
                d.sort_desc = prefs.sort_desc;
                d.always_on_top = prefs.top;
                d.tree_mode = prefs.tree;
            });
            init_pdh();
            refresh_data(hwnd);
            SetTimer(hwnd, TIMER_TICK, 1500, None);
            0
        }
        WM_SETTINGCHANGE => { apply_theme(hwnd); InvalidateRect(hwnd, null_mut(), FALSE); 0 }
        WM_ERASEBKGND => 1,
        WM_PAINT => { paint(hwnd); 0 }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let (prompt_open, prio_open, aff_open, props_open) = DATA.with(|d| {
                let d = d.borrow();
                (d.prompt.is_some(), d.prio_pid != 0, d.aff_open, d.props_open)
            });
            let h = if prompt_open {
                prompt_hit(rc.right, rc.bottom, x, y)
            } else if prio_open {
                priority_hit(rc.right, rc.bottom, x, y)
            } else if aff_open {
                let (n, sys) = DATA.with(|d| { let d = d.borrow(); (d.cpu_count.min(64).max(1), d.aff_sys) });
                affinity_hit(rc.right, rc.bottom, x, y, n, sys)
            } else if props_open {
                let n = DATA.with(|d| d.borrow().props_lines.len());
                props_hit(rc.right, rc.bottom, x, y, n)
            } else {
                hit_test(rc.right, rc.bottom, x, y)
            };
            let changed = DATA.with(|d| { let mut d = d.borrow_mut(); if d.hover != h { d.hover = h; true } else { false } });
            if changed { InvalidateRect(hwnd, null_mut(), FALSE); }
            let mut tme: TRACKMOUSEEVENT = std::mem::zeroed();
            tme.cbSize = std::mem::size_of::<TRACKMOUSEEVENT>() as u32;
            tme.dwFlags = TME_LEAVE;
            tme.hwndTrack = hwnd;
            TrackMouseEvent(&mut tme);
            0
        }
        WM_MOUSELEAVE => { DATA.with(|d| d.borrow_mut().hover = HIT_NONE); InvalidateRect(hwnd, null_mut(), FALSE); 0 }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            if DATA.with(|d| d.borrow().prompt.is_some()) {
                match prompt_hit(rc.right, rc.bottom, x, y) {
                    HIT_PROMPT_OK => run_new_task(hwnd, false),
                    HIT_PROMPT_ADMIN => run_new_task(hwnd, true),
                    HIT_PROMPT_CANCEL => {
                        DATA.with(|d| { let mut d = d.borrow_mut(); d.prompt = None; d.prompt_err.clear(); d.hover = HIT_NONE; });
                        InvalidateRect(hwnd, null_mut(), FALSE);
                    }
                    _ => {}
                }
                return 0;
            }
            if DATA.with(|d| d.borrow().prio_pid != 0) {
                let pid = DATA.with(|d| d.borrow().prio_pid);
                match priority_hit(rc.right, rc.bottom, x, y) {
                    HIT_PRIO_CANCEL => {
                        DATA.with(|d| { let mut d = d.borrow_mut(); d.prio_pid = 0; d.prio_name.clear(); d.hover = HIT_NONE; });
                        InvalidateRect(hwnd, null_mut(), FALSE);
                    }
                    h if h <= HIT_PRIO_BASE && h > HIT_PRIO_BASE - 6 => {
                        let idx = (HIT_PRIO_BASE - h) as usize;
                        if let Some(&(class, _)) = PRIORITY_LEVELS.get(idx) {
                            apply_priority(hwnd, pid, class);
                        }
                    }
                    _ => {}
                }
                return 0;
            }
            if DATA.with(|d| d.borrow().aff_open) {
                let (pid, n, sys) = DATA.with(|d| { let d = d.borrow(); (d.aff_pid, d.cpu_count.min(64).max(1), d.aff_sys) });
                match affinity_hit(rc.right, rc.bottom, x, y, n, sys) {
                    HIT_AFF_CANCEL => {
                        DATA.with(|d| { let mut d = d.borrow_mut(); d.aff_open = false; d.aff_name.clear(); d.hover = HIT_NONE; });
                        InvalidateRect(hwnd, null_mut(), FALSE);
                    }
                    HIT_AFF_APPLY => {
                        let mask = DATA.with(|d| { let d = d.borrow(); d.aff_mask & d.aff_sys });
                        if mask != 0 { apply_affinity(hwnd, pid, mask); }
                    }
                    HIT_AFF_ALL => {
                        let nmask: u64 = if n >= 64 { u64::MAX } else { (1u64 << n) - 1 };
                        DATA.with(|d| { let mut d = d.borrow_mut(); d.aff_mask = d.aff_sys & nmask; });
                        InvalidateRect(hwnd, null_mut(), FALSE);
                    }
                    HIT_AFF_CLEAR => {
                        DATA.with(|d| { d.borrow_mut().aff_mask = 0; });
                        InvalidateRect(hwnd, null_mut(), FALSE);
                    }
                    h if h <= HIT_AFF_BASE && h > HIT_AFF_BASE - 64 => {
                        let i = (HIT_AFF_BASE - h) as usize;
                        DATA.with(|d| {
                            let mut d = d.borrow_mut();
                            if i < n && ((d.aff_sys >> i) & 1) == 1 { d.aff_mask ^= 1u64 << i; }
                        });
                        InvalidateRect(hwnd, null_mut(), FALSE);
                    }
                    _ => {}
                }
                return 0;
            }
            if DATA.with(|d| d.borrow().props_open) {
                let n = DATA.with(|d| d.borrow().props_lines.len());
                if props_hit(rc.right, rc.bottom, x, y, n) == HIT_PROPS_CLOSE {
                    DATA.with(|d| {
                        let mut d = d.borrow_mut();
                        d.props_open = false;
                        d.props_name.clear();
                        d.props_lines.clear();
                        d.hover = HIT_NONE;
                    });
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                return 0;
            }
            let h = hit_test(rc.right, rc.bottom, x, y);
            let view = DATA.with(|d| d.borrow().view);
            match h {
                HIT_WIN_MIN => { ShowWindow(hwnd, SW_MINIMIZE); }
                HIT_WIN_MAX => {
                    if IsZoomed(hwnd) != 0 { ShowWindow(hwnd, SW_RESTORE); } else { ShowWindow(hwnd, SW_MAXIMIZE); }
                }
                HIT_WIN_CLOSE => { PostMessageW(hwnd, WM_CLOSE, 0, 0); }
                HIT_BACK => { DATA.with(|d| d.borrow_mut().view = ViewMode::Processes); InvalidateRect(hwnd, null_mut(), FALSE); }
                HIT_PIN => {
                    let top = DATA.with(|d| { let mut d = d.borrow_mut(); d.always_on_top = !d.always_on_top; d.always_on_top });
                    let flag = if top { HWND_TOPMOST } else { HWND_NOTOPMOST };
                    SetWindowPos(hwnd, flag, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
                    save_prefs(hwnd);
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                HIT_STARTUP_BTN => {
                    let st = load_startup_items();
                    DATA.with(|d| {
                        let mut d = d.borrow_mut();
                        d.startup = st;
                        d.view = if d.view == ViewMode::Startup { ViewMode::Processes } else { ViewMode::Startup };
                        d.filter.clear();
                        d.filter_focused = false;
                        d.scroll = 0;
                        d.hover = HIT_NONE;
                    });
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                HIT_SERVICES_BTN => {
                    let target = DATA.with(|d| { let d = d.borrow(); if d.view == ViewMode::Services { ViewMode::Processes } else { ViewMode::Services } });
                    DATA.with(|d| {
                        let mut d = d.borrow_mut();
                        d.view = target;
                        d.filter.clear();
                        d.filter_focused = false;
                        d.scroll = 0;
                        d.hover = HIT_NONE;
                    });
                    if target == ViewMode::Services {
                        refresh_services(hwnd);
                    }
                    refresh_data(hwnd);
                }
                HIT_USERS_BTN => {
                    let target = DATA.with(|d| { let d = d.borrow(); if d.view == ViewMode::Users { ViewMode::Processes } else { ViewMode::Users } });
                    DATA.with(|d| {
                        let mut d = d.borrow_mut();
                        d.view = target;
                        d.filter.clear();
                        d.filter_focused = false;
                        d.scroll = 0;
                        d.hover = HIT_NONE;
                    });
                    refresh_data(hwnd);
                }
                HIT_DETAILS_BTN => {
                    let target = DATA.with(|d| { let d = d.borrow(); if d.view == ViewMode::Details { ViewMode::Processes } else { ViewMode::Details } });
                    DATA.with(|d| {
                        let mut d = d.borrow_mut();
                        d.view = target;
                        d.filter.clear();
                        d.filter_focused = false;
                        d.scroll = 0;
                        d.hover = HIT_NONE;
                    });
                    refresh_data(hwnd);
                }
                HIT_TREE_BTN => {
                    DATA.with(|d| {
                        let mut d = d.borrow_mut();
                        d.tree_mode = !d.tree_mode;
                        d.scroll = 0;
                    });
                    save_prefs(hwnd);
                    refresh_data(hwnd);
                }
                c if c <= HIT_CARD_BASE && c > HIT_CARD_BASE - 5 => {
                    let kind = PerfKind::from_idx((HIT_CARD_BASE - c) as usize);
                    DATA.with(|d| {
                        let mut d = d.borrow_mut();
                        d.view = if d.view == ViewMode::Perf(kind) { ViewMode::Processes } else { ViewMode::Perf(kind) };
                    });
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                c if c <= HIT_COL_BASE && c > HIT_COL_BASE - 8 => {
                    let target = match HIT_COL_BASE - c {
                        0 => SortCol::Name, 1 => SortCol::Status, 2 => SortCol::Pid, 3 => SortCol::Cpu,
                        4 => SortCol::Ram, 5 => SortCol::User, 6 => SortCol::Threads, _ => SortCol::Handles,
                    };
                    let re_tree = DATA.with(|d| {
                        let mut d = d.borrow_mut();
                        if d.sort_col == target { d.sort_desc = !d.sort_desc; } else { d.sort_col = target; d.sort_desc = target != SortCol::Name; }
                        d.scroll = 0;
                        let (col, desc) = (d.sort_col, d.sort_desc);
                        if d.tree_mode && d.view == ViewMode::Processes { true } else { sort_procs(&mut d.procs, col, desc); false }
                    });
                    save_prefs(hwnd);
                    if re_tree { refresh_data(hwnd); } else { InvalidateRect(hwnd, null_mut(), FALSE); }
                }
                HIT_REFRESH => {
                    match view {
                        ViewMode::Startup => {
                            let st = load_startup_items();
                            DATA.with(|d| d.borrow_mut().startup = st);
                        }
                        ViewMode::Services => { refresh_services(hwnd); }
                        _ => {}
                    }
                    refresh_data(hwnd);
                }
                HIT_SORT => {
                    let need_refresh = if view != ViewMode::Processes {
                        DATA.with(|d| { let mut d = d.borrow_mut(); d.view = ViewMode::Processes; d.scroll = 0; d.filter.clear(); d.filter_focused = false; });
                        true
                    } else {
                        DATA.with(|d| {
                            let mut d = d.borrow_mut();
                            d.sort_col = match d.sort_col {
                                SortCol::Ram => SortCol::Cpu, SortCol::Cpu => SortCol::Name, SortCol::Name => SortCol::Status,
                                SortCol::Status => SortCol::Pid, SortCol::Pid => SortCol::User, SortCol::User => SortCol::Threads,
                                SortCol::Threads | SortCol::Handles => SortCol::Ram,
                            };
                            d.sort_desc = d.sort_col != SortCol::Name;
                            d.scroll = 0;
                            let (col, desc) = (d.sort_col, d.sort_desc);
                            if d.tree_mode { true } else { sort_procs(&mut d.procs, col, desc); false }
                        })
                    };
                    save_prefs(hwnd);
                    if need_refresh { refresh_data(hwnd); } else { InvalidateRect(hwnd, null_mut(), FALSE); }
                }
                HIT_END => { let pid = DATA.with(|d| d.borrow().selected_pid); end_pid(hwnd, pid); }
                HIT_BOOST => boost_ram(hwnd),
                HIT_FILTER => { DATA.with(|d| d.borrow_mut().filter_focused = true); InvalidateRect(hwnd, null_mut(), FALSE); }
                idx if idx >= 0 => {
                    if view == ViewMode::Startup {
                        let item = DATA.with(|d| d.borrow().startup.get(idx as usize).cloned());
                        if let Some(it) = item {
                            toggle_startup_item(&it);
                            let st = load_startup_items();
                            DATA.with(|d| d.borrow_mut().startup = st);
                            InvalidateRect(hwnd, null_mut(), FALSE);
                        }
                    } else if view == ViewMode::Services {
                        DATA.with(|d| d.borrow_mut().filter_focused = false);
                        InvalidateRect(hwnd, null_mut(), FALSE);
                    } else if view == ViewMode::Users {
                        DATA.with(|d| {
                            let mut d = d.borrow_mut();
                            d.filter_focused = false;
                            if let Some(u) = d.user_rows.get(idx as usize) { d.sel_user_session = u.session; }
                        });
                        InvalidateRect(hwnd, null_mut(), FALSE);
                    } else {
                        let mut handled = false;
                        if view == ViewMode::Processes {
                            let info = DATA.with(|d| { let d = d.borrow(); d.procs.get(idx as usize).map(|p| (p.depth, p.has_kids, p.pid, d.tree_mode)) });
                            if let Some((depth, has_kids, pid, tree_mode)) = info {
                                if tree_mode && has_kids {
                                    let ax = 28 + depth.max(0) * 14;
                                    if x >= ax && x < ax + 18 {
                                        DATA.with(|d| {
                                            let mut d = d.borrow_mut();
                                            if !d.collapsed.remove(&pid) { d.collapsed.insert(pid); }
                                        });
                                        refresh_data(hwnd);
                                        handled = true;
                                    }
                                }
                            }
                        }
                        if !handled {
                            DATA.with(|d| {
                                let mut d = d.borrow_mut();
                                d.filter_focused = false;
                                if let Some(p) = d.procs.get(idx as usize) { d.selected_pid = p.pid; }
                            });
                            InvalidateRect(hwnd, null_mut(), FALSE);
                        }
                    }
                }
                _ => { DATA.with(|d| d.borrow_mut().filter_focused = false); InvalidateRect(hwnd, null_mut(), FALSE); }
            }
            0
        }
        WM_RBUTTONDOWN => {
            if DATA.with(|d| d.borrow().modal_open()) { return 0; }
            let view = DATA.with(|d| d.borrow().view);
            if matches!(view, ViewMode::Perf(_) | ViewMode::Startup | ViewMode::Users) { return 0; }
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let h = hit_test(rc.right, rc.bottom, x, y);
            if view == ViewMode::Services {
                if h >= 0 {
                    let svc = DATA.with(|d| { let d = d.borrow(); d.services.get(h as usize).map(|s| (s.name.clone(), s.display.clone(), s.pid)) });
                    if let Some((name, display, pid)) = svc { show_service_menu(hwnd, name, display, pid); }
                }
                return 0;
            }
            if h < 0 {
                show_list_menu(hwnd);
            } else if h >= 0 {
                let picked = DATA.with(|d| {
                    let mut d = d.borrow_mut();
                    let found = d.procs.get(h as usize).map(|p| (p.pid, p.name.clone()));
                    if let Some((pid, _)) = &found { d.selected_pid = *pid; }
                    found
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
                if let Some((pid, name)) = picked { show_process_menu(hwnd, pid, name); }
            }
            0
        }
        WM_MOUSEWHEEL => {
            if DATA.with(|d| d.borrow().modal_open()) { return 0; }
            let delta = ((wparam >> 16) & 0xFFFF) as u16 as i16 as i32;
            let step = if delta > 0 { -3 } else { 3 };
            DATA.with(|d| {
                let mut d = d.borrow_mut();
                if matches!(d.view, ViewMode::Processes | ViewMode::Details) {
                    let max_s = (d.procs.len() as i32 - 12).max(0);
                    d.scroll = (d.scroll + step).clamp(0, max_s);
                } else if d.view == ViewMode::Services {
                    let max_s = (d.services.len() as i32 - 12).max(0);
                    d.scroll = (d.scroll + step).clamp(0, max_s);
                } else if d.view == ViewMode::Users {
                    let max_s = (d.user_rows.len() as i32 - 12).max(0);
                    d.scroll = (d.scroll + step).clamp(0, max_s);
                }
            });
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_CHAR => {
            let ch = wparam as u32;
            if DATA.with(|d| d.borrow().prompt.is_some()) {
                DATA.with(|d| {
                    let mut d = d.borrow_mut();
                    if let Some(p) = d.prompt.as_mut() {
                        if ch == 8 {
                            p.pop();
                        } else if ch >= 32 && ch != 127 && p.chars().count() < 260 {
                            if let Some(c) = char::from_u32(ch) { p.push(c); }
                        }
                    }
                    d.prompt_err.clear();
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }
            if DATA.with(|d| d.borrow().modal_open()) { return 0; }
            let view = DATA.with(|d| d.borrow().view);
            if view == ViewMode::Services {
                let changed = DATA.with(|d| {
                    let mut d = d.borrow_mut();
                    if ch == 8 { d.filter_focused = true; d.filter.pop(); d.scroll = 0; true }
                    else if ch >= 32 && ch < 127 && d.filter.len() < 48 {
                        d.filter_focused = true;
                        if let Some(c) = char::from_u32(ch) { d.filter.push(c); d.scroll = 0; return true; }
                        false
                    } else { false }
                });
                if changed { apply_service_filter(hwnd); }
                return 0;
            }
            if view != ViewMode::Processes && view != ViewMode::Details { return 0; }
            let changed = DATA.with(|d| {
                let mut d = d.borrow_mut();
                if ch == 8 { d.filter_focused = true; d.filter.pop(); d.scroll = 0; true }
                else if ch >= 32 && ch < 127 && d.filter.len() < 48 {
                    d.filter_focused = true;
                    if let Some(c) = char::from_u32(ch) { d.filter.push(c); d.scroll = 0; return true; }
                    false
                } else { false }
            });
            if changed { refresh_data(hwnd); }
            0
        }
        WM_KEYDOWN => {
            let vk = wparam as u16;
            let ctrl = (windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyState(0x11) as u16 & 0x8000) != 0;
            if DATA.with(|d| d.borrow().prompt.is_some()) {
                if vk == VK_ESCAPE {
                    DATA.with(|d| { let mut d = d.borrow_mut(); d.prompt = None; d.prompt_err.clear(); d.hover = HIT_NONE; });
                    InvalidateRect(hwnd, null_mut(), FALSE);
                } else if vk == VK_RETURN {
                    run_new_task(hwnd, false);
                }
                return 0;
            }
            if DATA.with(|d| d.borrow().prio_pid != 0) {
                if vk == VK_ESCAPE {
                    DATA.with(|d| { let mut d = d.borrow_mut(); d.prio_pid = 0; d.prio_name.clear(); d.hover = HIT_NONE; });
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                return 0;
            }
            if DATA.with(|d| d.borrow().aff_open) {
                if vk == VK_ESCAPE {
                    DATA.with(|d| { let mut d = d.borrow_mut(); d.aff_open = false; d.aff_name.clear(); d.hover = HIT_NONE; });
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                return 0;
            }
            if DATA.with(|d| d.borrow().props_open) {
                if vk == VK_ESCAPE || vk == VK_RETURN {
                    DATA.with(|d| { let mut d = d.borrow_mut(); d.props_open = false; d.props_name.clear(); d.props_lines.clear(); d.hover = HIT_NONE; });
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                return 0;
            }
            if vk == VK_ESCAPE {
                let view = DATA.with(|d| d.borrow().view);
                if view == ViewMode::Services {
                    let had_filter = DATA.with(|d| {
                        let mut d = d.borrow_mut();
                        let had = !d.filter.is_empty() || d.filter_focused;
                        d.filter.clear();
                        d.filter_focused = false;
                        d.scroll = 0;
                        had
                    });
                    if had_filter {
                        apply_service_filter(hwnd);
                    } else {
                        DATA.with(|d| d.borrow_mut().view = ViewMode::Processes);
                        refresh_data(hwnd);
                    }
                } else if view == ViewMode::Users {
                    DATA.with(|d| { let mut d = d.borrow_mut(); d.view = ViewMode::Processes; d.scroll = 0; });
                    refresh_data(hwnd);
                } else if view == ViewMode::Details {
                    let had_filter = DATA.with(|d| {
                        let mut d = d.borrow_mut();
                        let had = !d.filter.is_empty() || d.filter_focused;
                        if had { d.filter.clear(); d.filter_focused = false; d.scroll = 0; }
                        had
                    });
                    if had_filter {
                        refresh_data(hwnd);
                    } else {
                        DATA.with(|d| { let mut d = d.borrow_mut(); d.view = ViewMode::Processes; d.scroll = 0; });
                        refresh_data(hwnd);
                    }
                } else {
                    DATA.with(|d| {
                        let mut d = d.borrow_mut();
                        if d.view != ViewMode::Processes { d.view = ViewMode::Processes; }
                        else { d.filter.clear(); d.filter_focused = false; d.scroll = 0; }
                    });
                    refresh_data(hwnd);
                }
            } else if ctrl && vk == b'F' as u16 {
                DATA.with(|d| {
                    let mut d = d.borrow_mut();
                    d.view = ViewMode::Processes;
                    d.filter_focused = true;
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
            } else if ctrl && vk == b'R' as u16 {
                open_run_prompt(hwnd);
            } else if vk == 0x74 /* VK_F5 */ {
                let view = DATA.with(|d| d.borrow().view);
                if view == ViewMode::Services { refresh_services(hwnd); } else { refresh_data(hwnd); }
            } else if vk == 0x2E /* VK_DELETE */ {
                let is_filtering = DATA.with(|d| d.borrow().filter_focused);
                let view = DATA.with(|d| d.borrow().view);
                if !is_filtering && matches!(view, ViewMode::Processes | ViewMode::Details) {
                    let pid = DATA.with(|d| d.borrow().selected_pid);
                    end_pid(hwnd, pid);
                }
            } else if vk == 0x26 || vk == 0x28 || vk == 0x21 || vk == 0x22 || vk == 0x24 || vk == 0x23 {
                let filtering = DATA.with(|d| d.borrow().filter_focused);
                if !filtering { nudge_selection(hwnd, vk); }
            }
            0
        }
        WM_TIMER => { if wparam == TIMER_TICK { refresh_data(hwnd); } 0 }
        WM_DESTROY => { save_prefs(hwnd); KillTimer(hwnd, TIMER_TICK); close_pdh(); PostQuitMessage(0); 0 }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn main() {
    unsafe {
        let hinst = GetModuleHandleW(null_mut());
        let cls = wide("WinRustTaskMgr");
        let h_lg = make_ferrum_icon(32);
        let h_sm = make_ferrum_icon(16);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: h_lg,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null_mut(),
            lpszClassName: cls.as_ptr(),
            hIconSm: h_sm,
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            0, cls.as_ptr(), wide("Ferrum Tasks").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT, CW_USEDEFAULT, 980, 660,
            null_mut(), null_mut(), hinst, null_mut(),
        );
        if hwnd.is_null() { return; }
        // Trigger WM_NCCALCSIZE immediately so Windows never draws a duplicate native titlebar.
        SetWindowPos(hwnd, null_mut(), 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER);
        let prefs = load_prefs();
        if let Some((x, y, pw, ph)) = prefs.rect {
            SetWindowPos(hwnd, null_mut(), x, y, pw, ph, SWP_NOZORDER | SWP_NOACTIVATE);
        }
        if prefs.top {
            SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
        if prefs.maximized {
            ShowWindow(hwnd, SW_SHOWMAXIMIZED);
        }
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
