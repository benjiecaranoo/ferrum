#![windows_subsystem = "windows"]
#![allow(non_snake_case)]

//! winrust-taskmgr: sleek, Windows 11 style native Win32 Task Manager in Rust.
//! Double-buffered custom dark UI with live CPU sparkline, RAM card, inline
//! per-process memory bars, hover/selection highlights, filter, and sort.

use std::collections::{HashMap, VecDeque};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::SystemInformation::{
    GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_TERMINATE,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const TIMER_TICK: usize = 1;
const WM_MOUSELEAVE: u32 = 0x02A3;

const COL_BG: u32 = 0x00181818;
const COL_CARD: u32 = 0x00242424;
const COL_ROW_ALT: u32 = 0x00202020;
const COL_ROW_HOV: u32 = 0x002E2E2E;
const COL_ROW_SEL: u32 = 0x00363636;
const COL_BORDER: u32 = 0x00383838;
const COL_TEXT: u32 = 0x00F4F4F4;
const COL_DIM: u32 = 0x00A0A0A0;
const COL_ACCENT: u32 = 0x00FF9A3C; // BGR: crisp Fluent sky-blue (#3C9AFF)
const COL_NET: u32 = 0x0090D84E;    // BGR: clean emerald green (#4ED890)
const COL_GPU: u32 = 0x00F080A0;    // BGR: soft violet (#A080F0)
const COL_DANGER: u32 = 0x004A4AE8; // BGR: clean red (#E84A4A)
const COL_BAR_BG: u32 = 0x00333333;

const HIT_NONE: i32 = -1;
const HIT_SORT: i32 = -2;
const HIT_REFRESH: i32 = -3;
const HIT_END: i32 = -4;
const HIT_FILTER: i32 = -5;

const ROW_H: i32 = 30;
const HDR_H: i32 = 96;
const TBL_HDR_H: i32 = 28;
const FOOTER_H: i32 = 48;

struct ProcRow {
    pid: u32,
    name: String,
    ram_mb: f64,
    cpu_pct: f64,
    threads: u32,
}

struct AppData {
    procs: Vec<ProcRow>,
    prev_times: HashMap<u32, u64>,
    prev_wall: u64,
    cpu_hist: VecDeque<f64>,
    net_hist: VecDeque<f64>,
    gpu_hist: VecDeque<f64>,
    prev_net_bytes: u64,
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
    sort_by_cpu: bool,
    filter: String,
    filter_focused: bool,
    scroll: i32,
    hover: i32,
    selected_pid: u32,
}

thread_local! {
    static DATA: std::cell::RefCell<AppData> = std::cell::RefCell::new(AppData {
        procs: Vec::new(),
        prev_times: HashMap::new(),
        prev_wall: 0,
        cpu_hist: VecDeque::from(vec![0.0; 36]),
        net_hist: VecDeque::from(vec![0.0; 36]),
        gpu_hist: VecDeque::from(vec![0.0; 36]),
        prev_net_bytes: 0,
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
        sort_by_cpu: false,
        filter: String::new(),
        filter_focused: false,
        scroll: 0,
        hover: HIT_NONE,
        selected_pid: 0,
    });
}

static mut PDH_QUERY: *mut core::ffi::c_void = null_mut();
static mut PDH_GPU: *mut core::ffi::c_void = null_mut();

unsafe fn read_network_totals() -> (u64, u64) {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        FreeMibTable, GetIfTable2, MIB_IF_TABLE2,
    };
    let mut table: *mut MIB_IF_TABLE2 = null_mut();
    if GetIfTable2(&mut table) != 0 || table.is_null() {
        return (0, 0);
    }
    let count = (*table).NumEntries as usize;
    let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), count);
    let mut total_in = 0u64;
    let mut total_out = 0u64;
    for r in rows {
        // Skip loopback (24) and down interfaces (OperStatus != 1).
        if r.Type == 24 || r.OperStatus != 1 {
            continue;
        }
        total_in = total_in.saturating_add(r.InOctets);
        total_out = total_out.saturating_add(r.OutOctets);
    }
    FreeMibTable(table as *const _);
    (total_in, total_out)
}

unsafe fn init_gpu_counter() {
    use windows_sys::Win32::System::Performance::{
        PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhOpenQueryW,
    };
    let mut q: *mut core::ffi::c_void = null_mut();
    if PdhOpenQueryW(null_mut(), 0, &mut q) == 0 {
        let mut c: *mut core::ffi::c_void = null_mut();
        let path = wide("\\GPU Engine(*engtype_3D)\\Utilization Percentage");
        if PdhAddEnglishCounterW(q, path.as_ptr(), 0, &mut c) == 0 {
            let _ = PdhCollectQueryData(q);
            PDH_QUERY = q;
            PDH_GPU = c;
        } else {
            let _ = PdhCloseQuery(q);
        }
    }
}

unsafe fn read_gpu_pct() -> f64 {
    use windows_sys::Win32::System::Performance::{
        PdhCollectQueryData, PdhGetFormattedCounterArrayW, PDH_FMT_COUNTERVALUE_ITEM_W,
        PDH_FMT_DOUBLE,
    };
    if PDH_QUERY.is_null() || PDH_GPU.is_null() {
        return 0.0;
    }
    if PdhCollectQueryData(PDH_QUERY) != 0 {
        return 0.0;
    }
    let mut buf_size = 0u32;
    let mut item_count = 0u32;
    let _ = PdhGetFormattedCounterArrayW(
        PDH_GPU,
        PDH_FMT_DOUBLE,
        &mut buf_size,
        &mut item_count,
        null_mut(),
    );
    if buf_size == 0 || buf_size > 1024 * 1024 {
        return 0.0;
    }
    let words = (buf_size as usize + 7) / 8;
    let mut buf = vec![0u64; words];
    let items_ptr = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
    if PdhGetFormattedCounterArrayW(
        PDH_GPU,
        PDH_FMT_DOUBLE,
        &mut buf_size,
        &mut item_count,
        items_ptr,
    ) != 0
    {
        return 0.0;
    }
    let items = std::slice::from_raw_parts(items_ptr, item_count as usize);
    let mut sum = 0.0f64;
    for it in items {
        if it.FmtValue.CStatus == 0 {
            let v = it.FmtValue.Anonymous.doubleValue;
            if v.is_finite() && v > 0.0 {
                sum += v;
            }
        }
    }
    sum.clamp(0.0, 100.0)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn filetime_u64(ft: &FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64
}

unsafe fn proc_stats(pid: u32) -> (f64, u64) {
    let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
    if h.is_null() {
        return (0.0, 0);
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
    CloseHandle(h);
    (ram, cpu)
}

unsafe fn refresh_data(hwnd: HWND) {
    let now_wall = GetTickCount64() * 10_000;
    let (prev_times, prev_wall, filter, sort_by_cpu) = DATA.with(|d| {
        let d = d.borrow();
        (
            d.prev_times.clone(),
            d.prev_wall,
            d.filter.trim().to_lowercase(),
            d.sort_by_cpu,
        )
    });
    let wall_delta = if prev_wall > 0 && now_wall > prev_wall {
        (now_wall - prev_wall) as f64
    } else {
        0.0
    };
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get() as f64)
        .unwrap_or(1.0);

    let mut rows = Vec::with_capacity(256);
    let mut new_times = HashMap::with_capacity(256);
    let mut cpu_sum = 0.0f64;

    let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
    if snap != INVALID_HANDLE_VALUE {
        let mut pe: PROCESSENTRY32W = std::mem::zeroed();
        pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut pe) != 0 {
            loop {
                let len = pe
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(pe.szExeFile.len());
                let name = String::from_utf16_lossy(&pe.szExeFile[..len]);
                let (ram_mb, cpu_time) = proc_stats(pe.th32ProcessID);
                new_times.insert(pe.th32ProcessID, cpu_time);
                let cpu_pct = if wall_delta > 0.0 && pe.th32ProcessID > 0 {
                    if let Some(&old) = prev_times.get(&pe.th32ProcessID) {
                        if cpu_time >= old {
                            ((cpu_time - old) as f64 / (wall_delta * cpus) * 100.0)
                                .clamp(0.0, 100.0)
                        } else {
                            0.0
                        }
                    } else {
                        0.0
                    }
                } else {
                    0.0
                };
                cpu_sum += cpu_pct;
                if filter.is_empty() || name.to_lowercase().contains(&filter) {
                    rows.push(ProcRow {
                        pid: pe.th32ProcessID,
                        name,
                        ram_mb,
                        cpu_pct,
                        threads: pe.cntThreads,
                    });
                }
                if Process32NextW(snap, &mut pe) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }

    if sort_by_cpu {
        rows.sort_by(|a, b| {
            b.cpu_pct
                .partial_cmp(&a.cpu_pct)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(
                    b.ram_mb
                        .partial_cmp(&a.ram_mb)
                        .unwrap_or(std::cmp::Ordering::Equal),
                )
        });
    } else {
        rows.sort_by(|a, b| {
            b.ram_mb
                .partial_cmp(&a.ram_mb)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
    }

    let mut ms: MEMORYSTATUSEX = std::mem::zeroed();
    ms.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    let _ = GlobalMemoryStatusEx(&mut ms);
    let total_gb = ms.ullTotalPhys as f64 / (1024.0 * 1024.0 * 1024.0);
    let used_gb =
        (ms.ullTotalPhys.saturating_sub(ms.ullAvailPhys)) as f64 / (1024.0 * 1024.0 * 1024.0);
    let total_cpu = cpu_sum.clamp(0.0, 100.0);

    let (net_in, net_out) = read_network_totals();
    let gpu_pct = read_gpu_pct();

    DATA.with(|d| {
        let mut d = d.borrow_mut();
        d.procs = rows;
        d.prev_times = new_times;
        d.prev_wall = now_wall;
        d.total_cpu = total_cpu;
        d.ram_used_gb = used_gb;
        d.ram_total_gb = total_gb;
        d.ram_pct = ms.dwMemoryLoad;
        d.gpu_pct = gpu_pct;

        if wall_delta > 0.0 {
            let secs = wall_delta / 10_000_000.0;
            if d.prev_net_in > 0 && net_in >= d.prev_net_in {
                d.net_down_mbps = ((net_in - d.prev_net_in) as f64 * 8.0) / (secs * 1_000_000.0);
            }
            if d.prev_net_out > 0 && net_out >= d.prev_net_out {
                d.net_up_mbps = ((net_out - d.prev_net_out) as f64 * 8.0) / (secs * 1_000_000.0);
            }
            d.net_mbps = d.net_down_mbps + d.net_up_mbps;
            d.prev_net_bytes = net_in.saturating_add(net_out);
            d.prev_net_in = net_in;
            d.prev_net_out = net_out;

            d.cpu_hist.push_back(total_cpu);
            while d.cpu_hist.len() > 36 {
                d.cpu_hist.pop_front();
            }
            let net_mbps = d.net_mbps;
            d.net_hist.push_back(net_mbps);
            while d.net_hist.len() > 36 {
                d.net_hist.pop_front();
            }
            d.gpu_hist.push_back(gpu_pct);
            while d.gpu_hist.len() > 36 {
                d.gpu_hist.pop_front();
            }
        } else {
            d.prev_net_in = net_in;
            d.prev_net_out = net_out;
        }
    });
    InvalidateRect(hwnd, null_mut(), FALSE);
}

fn pt_in(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn footer_rects(w: i32, h: i32) -> (RECT, RECT, RECT, RECT) {
    let top = h - FOOTER_H + 8;
    let bot = h - 10;
    let r_ref = RECT {
        left: 16,
        top,
        right: 108,
        bottom: bot,
    };
    let r_sort = RECT {
        left: 118,
        top,
        right: 226,
        bottom: bot,
    };
    let r_end = RECT {
        left: w - 122,
        top,
        right: w - 16,
        bottom: bot,
    };
    let r_filter = RECT {
        left: 242,
        top,
        right: (w - 138).max(260),
        bottom: bot,
    };
    (r_ref, r_sort, r_filter, r_end)
}

fn hit_test(w: i32, h: i32, x: i32, y: i32) -> i32 {
    let (r_ref, r_sort, r_filter, r_end) = footer_rects(w, h);
    if pt_in(&r_ref, x, y) {
        return HIT_REFRESH;
    }
    if pt_in(&r_sort, x, y) {
        return HIT_SORT;
    }
    if pt_in(&r_end, x, y) {
        return HIT_END;
    }
    if pt_in(&r_filter, x, y) {
        return HIT_FILTER;
    }
    let list_top = HDR_H + TBL_HDR_H;
    let list_bot = h - FOOTER_H;
    if x >= 16 && x < w - 16 && y >= list_top && y < list_bot {
        let (scroll, len) = DATA.with(|d| {
            let d = d.borrow();
            (d.scroll, d.procs.len() as i32)
        });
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
    RoundRect(dc, r.left, r.top, r.right, r.bottom, rad * 2, rad * 2);
    SelectObject(dc, op);
    SelectObject(dc, ob);
    DeleteObject(br as HGDIOBJ);
    if border.is_some() {
        DeleteObject(pen as HGDIOBJ);
    }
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

unsafe fn make_font(px: i32, weight: i32, face: &str) -> HFONT {
    CreateFontW(
        -px,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        CLEARTYPE_QUALITY as u32,
        DEFAULT_PITCH as u32,
        wide(face).as_ptr(),
    )
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() {
        return;
    }
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    if w <= 0 || h <= 0 {
        EndPaint(hwnd, &ps);
        return;
    }

    let mem = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, w, h);
    let old_bmp = SelectObject(mem, bmp as HGDIOBJ);

    // Background
    let bg = CreateSolidBrush(COL_BG);
    FillRect(mem, &rc, bg);
    DeleteObject(bg as HGDIOBJ);

    let f_title = make_font(12, 600, "Segoe UI");
    let f_big = make_font(22, 600, "Segoe UI");
    let f_body = make_font(13, 400, "Segoe UI");
    let f_semi = make_font(13, 600, "Segoe UI");
    let f_mono = make_font(12, 400, "Consolas");

    DATA.with(|d| {
        let d = d.borrow();

        // Top 4 metric cards: CPU | Memory | Network | GPU
        let card_gap = 10;
        let card_w = (w - 32 - card_gap * 3) / 4;
        let mk_card = |i: i32| RECT {
            left: 16 + i * (card_w + card_gap),
            top: 12,
            right: 16 + i * (card_w + card_gap) + card_w,
            bottom: HDR_H - 10,
        };
        let cpu_card = mk_card(0);
        let ram_card = mk_card(1);
        let net_card = mk_card(2);
        let gpu_card = mk_card(3);
        for c in [&cpu_card, &ram_card, &net_card, &gpu_card] {
            round_rect_fill(mem, c, 8, COL_CARD, Some(COL_BORDER));
        }

        let draw_spark = |card: &RECT, hist: &VecDeque<f64>, max_val: f64, col: u32| {
            let sp_l = card.left + 84;
            let sp_r = card.right - 12;
            let sp_b = card.bottom - 12;
            let sp_h = 34;
            let n = hist.len().max(1);
            let avail = (sp_r - sp_l).max(8);
            let bw = (avail / n as i32).max(2);
            let scale_max = max_val.max(1.0);
            for (i, &val) in hist.iter().enumerate() {
                let x = sp_l + i as i32 * bw;
                if x + bw > sp_r + 1 {
                    break;
                }
                let bh = ((val / scale_max).clamp(0.0, 1.0) * sp_h as f64).round() as i32;
                let bar = RECT {
                    left: x,
                    top: sp_b - bh.max(2),
                    right: x + (bw - 1).max(1),
                    bottom: sp_b,
                };
                round_rect_fill(mem, &bar, 1, col, None);
            }
        };

        // 1. CPU card
        draw_text(mem, "CPU", &RECT { left: cpu_card.left + 12, top: cpu_card.top + 8, right: cpu_card.right - 12, bottom: cpu_card.top + 24 }, f_title, COL_DIM, DT_SINGLELINE | DT_LEFT);
        draw_text(mem, &format!("{:.1}%", d.total_cpu), &RECT { left: cpu_card.left + 12, top: cpu_card.top + 28, right: cpu_card.left + 86, bottom: cpu_card.bottom - 10 }, f_big, COL_TEXT, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
        draw_spark(&cpu_card, &d.cpu_hist, 100.0, COL_ACCENT);

        // 2. Memory card
        draw_text(mem, &format!("MEM · {}", d.procs.len()), &RECT { left: ram_card.left + 12, top: ram_card.top + 8, right: ram_card.right - 12, bottom: ram_card.top + 24 }, f_title, COL_DIM, DT_SINGLELINE | DT_LEFT);
        draw_text(mem, &format!("{}%", d.ram_pct), &RECT { left: ram_card.left + 12, top: ram_card.top + 26, right: ram_card.left + 72, bottom: ram_card.bottom - 18 }, f_big, COL_TEXT, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
        draw_text(mem, &format!("{:.1}/{:.0}G", d.ram_used_gb, d.ram_total_gb), &RECT { left: ram_card.left + 68, top: ram_card.top + 28, right: ram_card.right - 12, bottom: ram_card.bottom - 18 }, f_body, COL_DIM, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
        let rtrack = RECT { left: ram_card.left + 12, top: ram_card.bottom - 16, right: ram_card.right - 12, bottom: ram_card.bottom - 10 };
        round_rect_fill(mem, &rtrack, 3, COL_BAR_BG, None);
        let fw = ((rtrack.right - rtrack.left) as f32 * (d.ram_pct as f32 / 100.0)).round() as i32;
        if fw > 0 {
            round_rect_fill(mem, &RECT { right: (rtrack.left + fw).min(rtrack.right), ..rtrack }, 3, COL_ACCENT, None);
        }

        // 3. Network card
        let net_max = d.net_hist.iter().copied().fold(1.0f64, f64::max);
        draw_text(mem, &format!("NET  ↓{:.1} ↑{:.1}", d.net_down_mbps, d.net_up_mbps), &RECT { left: net_card.left + 12, top: net_card.top + 8, right: net_card.right - 8, bottom: net_card.top + 24 }, f_title, COL_DIM, DT_SINGLELINE | DT_LEFT | DT_END_ELLIPSIS);
        draw_text(mem, &format!("{:.1}", d.net_mbps), &RECT { left: net_card.left + 12, top: net_card.top + 26, right: net_card.left + 74, bottom: net_card.bottom - 18 }, f_big, COL_TEXT, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
        draw_text(mem, "Mbps", &RECT { left: net_card.left + 12, top: net_card.bottom - 20, right: net_card.left + 74, bottom: net_card.bottom - 6 }, f_title, COL_NET, DT_SINGLELINE | DT_LEFT);
        draw_spark(&net_card, &d.net_hist, net_max, COL_NET);

        // 4. GPU card
        draw_text(mem, "GPU 3D", &RECT { left: gpu_card.left + 12, top: gpu_card.top + 8, right: gpu_card.right - 12, bottom: gpu_card.top + 24 }, f_title, COL_DIM, DT_SINGLELINE | DT_LEFT);
        draw_text(mem, &format!("{:.0}%", d.gpu_pct), &RECT { left: gpu_card.left + 12, top: gpu_card.top + 28, right: gpu_card.left + 86, bottom: gpu_card.bottom - 10 }, f_big, COL_TEXT, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
        draw_spark(&gpu_card, &d.gpu_hist, 100.0, COL_GPU);

        // Table header
        let th_top = HDR_H;
        let col_pid = w - 294;
        let col_cpu = w - 224;
        let col_ram = w - 150;
        let col_thr = w - 62;
        draw_text(mem, "Name", &RECT { left: 26, top: th_top, right: col_pid, bottom: th_top + TBL_HDR_H }, f_title, COL_DIM, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
        draw_text(mem, "PID", &RECT { left: col_pid, top: th_top, right: col_cpu, bottom: th_top + TBL_HDR_H }, f_title, COL_DIM, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
        draw_text(mem, if d.sort_by_cpu { "CPU ▼" } else { "CPU" }, &RECT { left: col_cpu, top: th_top, right: col_ram, bottom: th_top + TBL_HDR_H }, f_title, if d.sort_by_cpu { COL_ACCENT } else { COL_DIM }, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
        draw_text(mem, if !d.sort_by_cpu { "Memory ▼" } else { "Memory" }, &RECT { left: col_ram, top: th_top, right: col_thr, bottom: th_top + TBL_HDR_H }, f_title, if !d.sort_by_cpu { COL_ACCENT } else { COL_DIM }, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
        draw_text(mem, "Thr", &RECT { left: col_thr, top: th_top, right: w - 20, bottom: th_top + TBL_HDR_H }, f_title, COL_DIM, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);

        // Process rows (clipped)
        let list_top = HDR_H + TBL_HDR_H;
        let list_bot = h - FOOTER_H;
        let list_bg = RECT {
            left: 16,
            top: list_top,
            right: w - 16,
            bottom: list_bot,
        };
        round_rect_fill(mem, &list_bg, 8, COL_CARD, Some(COL_BORDER));
        let vis = ((list_bot - list_top) / ROW_H).max(1) as usize;
        let max_ram = d.procs.iter().map(|p| p.ram_mb).fold(1.0f64, f64::max);

        for (slot, (idx, p)) in d
            .procs
            .iter()
            .enumerate()
            .skip(d.scroll.max(0) as usize)
            .take(vis)
            .enumerate()
        {
            let top = list_top + slot as i32 * ROW_H + 1;
            let bot = top + ROW_H - 2;
            let is_sel = p.pid == d.selected_pid;
            let is_hov = d.hover == idx as i32;
            let r_row = RECT { left: 18, top, right: w - 18, bottom: bot };
            if is_sel {
                round_rect_fill(mem, &r_row, 5, COL_ROW_SEL, None);
                let pill = RECT { left: 20, top: top + 6, right: 23, bottom: bot - 6 };
                round_rect_fill(mem, &pill, 2, COL_ACCENT, None);
            } else if is_hov {
                round_rect_fill(mem, &r_row, 5, COL_ROW_HOV, None);
            } else if slot % 2 == 1 {
                round_rect_fill(mem, &r_row, 4, COL_ROW_ALT, None);
            }

            // Inline mini memory bar cleanly underneath Memory text
            let mb_frac = (p.ram_mb / max_ram).clamp(0.0, 1.0) as f32;
            let bar_w = (68.0 * mb_frac).round() as i32;
            if bar_w > 2 {
                let mrect = RECT {
                    left: col_thr - 6 - bar_w,
                    top: bot - 3,
                    right: col_thr - 6,
                    bottom: bot - 1,
                };
                round_rect_fill(mem, &mrect, 1, COL_ACCENT, None);
            }

            draw_text(mem, &p.name, &RECT { left: 28, top, right: col_pid - 6, bottom: bot }, if is_sel { f_semi } else { f_body }, COL_TEXT, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
            draw_text(mem, &format!("{}", p.pid), &RECT { left: col_pid, top, right: col_cpu - 6, bottom: bot }, f_mono, COL_DIM, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
            draw_text(mem, &format!("{:.1}%", p.cpu_pct), &RECT { left: col_cpu, top, right: col_ram - 6, bottom: bot }, f_mono, if p.cpu_pct >= 5.0 { COL_ACCENT } else { COL_DIM }, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
            draw_text(mem, &format!("{:.1} MB", p.ram_mb), &RECT { left: col_ram, top, right: col_thr - 6, bottom: bot }, f_mono, COL_TEXT, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
            draw_text(mem, &format!("{}", p.threads), &RECT { left: col_thr, top, right: w - 24, bottom: bot }, f_mono, COL_DIM, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
        }

        // Footer buttons + filter pill
        let (r_ref, r_sort, r_filter, r_end) = footer_rects(w, h);
        round_rect_fill(mem, &r_ref, 6, if d.hover == HIT_REFRESH { COL_ROW_SEL } else { COL_CARD }, Some(COL_BORDER));
        draw_text(mem, "Refresh", &r_ref, f_semi, COL_TEXT, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

        round_rect_fill(mem, &r_sort, 6, if d.hover == HIT_SORT { COL_ROW_SEL } else { COL_CARD }, Some(COL_BORDER));
        draw_text(mem, if d.sort_by_cpu { "Sort: CPU" } else { "Sort: RAM" }, &r_sort, f_semi, COL_TEXT, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

        let f_border = if d.filter_focused { COL_ACCENT } else { COL_BORDER };
        round_rect_fill(mem, &r_filter, 6, COL_CARD, Some(f_border));
        let f_txt = if d.filter.is_empty() {
            if d.filter_focused { "|" } else { "Filter processes…" }
        } else if d.filter_focused {
            &format!("{}|", d.filter)
        } else {
            &d.filter
        };
        draw_text(mem, f_txt, &RECT { left: r_filter.left + 12, top: r_filter.top, right: r_filter.right - 12, bottom: r_filter.bottom }, f_body, if d.filter.is_empty() { COL_DIM } else { COL_TEXT }, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);

        let end_bg = if d.hover == HIT_END { COL_DANGER } else { COL_CARD };
        let end_bd = if d.hover == HIT_END { COL_DANGER } else { COL_BORDER };
        round_rect_fill(mem, &r_end, 6, end_bg, Some(end_bd));
        draw_text(mem, "End task", &r_end, f_semi, COL_TEXT, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
    });

    BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
    SelectObject(mem, old_bmp);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mem);
    DeleteObject(f_title as HGDIOBJ);
    DeleteObject(f_big as HGDIOBJ);
    DeleteObject(f_body as HGDIOBJ);
    DeleteObject(f_semi as HGDIOBJ);
    DeleteObject(f_mono as HGDIOBJ);
    EndPaint(hwnd, &ps);
}

unsafe fn end_selected(hwnd: HWND) {
    let pid = DATA.with(|d| d.borrow().selected_pid);
    if pid == 0 {
        return;
    }
    let h = OpenProcess(PROCESS_TERMINATE, FALSE, pid);
    if !h.is_null() {
        TerminateProcess(h, 1);
        CloseHandle(h);
        DATA.with(|d| d.borrow_mut().selected_pid = 0);
        refresh_data(hwnd);
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            let dark: i32 = 1;
            let _ = DwmSetWindowAttribute(
                hwnd,
                20,
                &dark as *const i32 as *const core::ffi::c_void,
                std::mem::size_of::<i32>() as u32,
            );
            init_gpu_counter();
            refresh_data(hwnd);
            SetTimer(hwnd, TIMER_TICK, 1500, None);
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let h = hit_test(rc.right, rc.bottom, x, y);
            let changed = DATA.with(|d| {
                let mut d = d.borrow_mut();
                if d.hover != h {
                    d.hover = h;
                    true
                } else {
                    false
                }
            });
            if changed {
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            let mut tme: TRACKMOUSEEVENT = std::mem::zeroed();
            tme.cbSize = std::mem::size_of::<TRACKMOUSEEVENT>() as u32;
            tme.dwFlags = TME_LEAVE;
            tme.hwndTrack = hwnd;
            TrackMouseEvent(&mut tme);
            0
        }
        WM_MOUSELEAVE => {
            DATA.with(|d| d.borrow_mut().hover = HIT_NONE);
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let h = hit_test(rc.right, rc.bottom, x, y);
            match h {
                HIT_REFRESH => refresh_data(hwnd),
                HIT_SORT => {
                    DATA.with(|d| {
                        let mut d = d.borrow_mut();
                        d.sort_by_cpu = !d.sort_by_cpu;
                        d.scroll = 0;
                    });
                    refresh_data(hwnd);
                }
                HIT_END => end_selected(hwnd),
                HIT_FILTER => {
                    DATA.with(|d| d.borrow_mut().filter_focused = true);
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                idx if idx >= 0 => {
                    DATA.with(|d| {
                        let mut d = d.borrow_mut();
                        d.filter_focused = false;
                        if let Some(p) = d.procs.get(idx as usize) {
                            d.selected_pid = p.pid;
                        }
                    });
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                _ => {
                    DATA.with(|d| d.borrow_mut().filter_focused = false);
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) & 0xFFFF) as u16 as i16 as i32;
            let step = if delta > 0 { -3 } else { 3 };
            DATA.with(|d| {
                let mut d = d.borrow_mut();
                let max_s = (d.procs.len() as i32 - 12).max(0);
                d.scroll = (d.scroll + step).clamp(0, max_s);
            });
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_CHAR => {
            let ch = wparam as u32;
            let changed = DATA.with(|d| {
                let mut d = d.borrow_mut();
                if ch == 8 {
                    d.filter_focused = true;
                    d.filter.pop();
                    d.scroll = 0;
                    true
                } else if ch >= 32 && ch < 127 && d.filter.len() < 48 {
                    d.filter_focused = true;
                    if let Some(c) = char::from_u32(ch) {
                        d.filter.push(c);
                        d.scroll = 0;
                        return true;
                    }
                    false
                } else {
                    false
                }
            });
            if changed {
                refresh_data(hwnd);
            }
            0
        }
        WM_KEYDOWN => {
            if wparam as u16 == VK_ESCAPE {
                DATA.with(|d| {
                    let mut d = d.borrow_mut();
                    d.filter.clear();
                    d.filter_focused = false;
                    d.scroll = 0;
                });
                refresh_data(hwnd);
            }
            0
        }
        WM_TIMER => {
            if wparam == TIMER_TICK {
                refresh_data(hwnd);
            }
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, TIMER_TICK);
            if !PDH_QUERY.is_null() {
                let _ = windows_sys::Win32::System::Performance::PdhCloseQuery(PDH_QUERY);
                PDH_QUERY = null_mut();
                PDH_GPU = null_mut();
            }
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn main() {
    unsafe {
        let hinst = GetModuleHandleW(null_mut());
        let cls = wide("WinRustTaskMgr");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null_mut(),
            lpszClassName: cls.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            0,
            cls.as_ptr(),
            wide("WinRust Task Manager").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            780,
            560,
            null_mut(),
            null_mut(),
            hinst,
            null_mut(),
        );
        if hwnd.is_null() {
            return;
        }
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
