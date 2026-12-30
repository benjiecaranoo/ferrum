//! Real Windows OLE drag-and-drop (`DoDragDrop` with `CF_HDROP`) so files
//! dragged out of Ferrum Files drop natively into ANY Windows application
//! (Chrome, Discord, VS Code, T3 Code, Desktop, Notepad, Photos, etc.).

use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr::{copy_nonoverlapping, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};

use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{DV_E_FORMATETC, E_NOINTERFACE, E_NOTIMPL, E_POINTER, S_FALSE, S_OK};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GHND};
use windows_sys::Win32::UI::Shell::DROPFILES;

const CF_HDROP: u16 = 15;
const DVASPECT_CONTENT: u32 = 1;
const TYMED_HGLOBAL: u32 = 1;

const DROPEFFECT_COPY: u32 = 1;
const DROPEFFECT_MOVE: u32 = 2;
const DROPEFFECT_LINK: u32 = 4;

const DRAGDROP_S_DROP: i32 = 0x0004_0100;
const DRAGDROP_S_CANCEL: i32 = 0x0004_0101;
const DRAGDROP_S_USEDEFAULTCURSORS: i32 = 0x0004_0102;

const MK_LBUTTON: u32 = 0x0001;

const IID_IUNKNOWN: GUID = GUID {
    data1: 0x0000_0000,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};
const IID_IDATAOBJECT: GUID = GUID {
    data1: 0x0000_010E,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};
const IID_IDROPSOURCE: GUID = GUID {
    data1: 0x0000_0121,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

#[repr(C)]
#[derive(Clone, Copy)]
struct FormatEtc {
    cf_format: u16,
    ptd: *mut c_void,
    dw_aspect: u32,
    lindex: i32,
    tymed: u32,
}

#[repr(C)]
struct StgMedium {
    tymed: u32,
    hglobal: *mut c_void,
    punk_for_release: *mut c_void,
}

#[link(name = "ole32")]
extern "system" {
    pub fn OleInitialize(pv_reserved: *mut c_void) -> i32;
    #[allow(dead_code)]
    pub fn OleUninitialize();
    fn DoDragDrop(
        p_data_obj: *mut c_void,
        p_drop_source: *mut c_void,
        dw_ok_effects: u32,
        pdw_effect: *mut u32,
    ) -> i32;
}

#[link(name = "shell32")]
extern "system" {
    fn SHCreateStdEnumFmtEtc(
        cfmt: u32,
        afmt: *const FormatEtc,
        ppenum_format_etc: *mut *mut c_void,
    ) -> i32;
}

fn guid_eq(a: &GUID, b: &GUID) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

fn hdrop_formatetc() -> FormatEtc {
    FormatEtc {
        cf_format: CF_HDROP,
        ptd: null_mut(),
        dw_aspect: DVASPECT_CONTENT,
        lindex: -1,
        tymed: TYMED_HGLOBAL,
    }
}

fn is_hdrop_request(fe: &FormatEtc) -> bool {
    fe.cf_format == CF_HDROP
        && (fe.dw_aspect & DVASPECT_CONTENT) != 0
        && (fe.tymed & TYMED_HGLOBAL) != 0
}

unsafe fn build_hdrop(paths: &[PathBuf]) -> *mut c_void {
    let mut wide_chars: Vec<u16> = Vec::new();
    for p in paths {
        wide_chars.extend(p.to_string_lossy().encode_utf16());
        wide_chars.push(0);
    }
    wide_chars.push(0); // double-null terminator

    let hdr_size = std::mem::size_of::<DROPFILES>();
    let bytes = hdr_size + wide_chars.len() * 2;
    let hglobal = GlobalAlloc(GHND, bytes);
    if hglobal.is_null() {
        return null_mut();
    }
    let ptr = GlobalLock(hglobal) as *mut u8;
    if ptr.is_null() {
        return null_mut();
    }
    let df = DROPFILES {
        pFiles: hdr_size as u32,
        pt: std::mem::zeroed(),
        fNC: 0,
        fWide: 1,
    };
    copy_nonoverlapping(&df as *const DROPFILES as *const u8, ptr, hdr_size);
    copy_nonoverlapping(
        wide_chars.as_ptr() as *const u8,
        ptr.add(hdr_size),
        wide_chars.len() * 2,
    );
    GlobalUnlock(hglobal);
    hglobal
}

// ---------------------------------------------------------------------------
// IDropSource implementation
// ---------------------------------------------------------------------------

#[repr(C)]
struct DropSourceVtbl {
    query_interface: unsafe extern "system" fn(*mut DropSourceObj, *const GUID, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut DropSourceObj) -> u32,
    release: unsafe extern "system" fn(*mut DropSourceObj) -> u32,
    query_continue_drag: unsafe extern "system" fn(*mut DropSourceObj, i32, u32) -> i32,
    give_feedback: unsafe extern "system" fn(*mut DropSourceObj, u32) -> i32,
}

#[repr(C)]
struct DropSourceObj {
    vtbl: *const DropSourceVtbl,
    refs: AtomicU32,
}

unsafe extern "system" fn ds_qi(this: *mut DropSourceObj, riid: *const GUID, ppv: *mut *mut c_void) -> i32 {
    if ppv.is_null() || riid.is_null() {
        return E_POINTER;
    }
    let iid = &*riid;
    if guid_eq(iid, &IID_IUNKNOWN) || guid_eq(iid, &IID_IDROPSOURCE) {
        *ppv = this as *mut c_void;
        ds_add_ref(this);
        S_OK
    } else {
        *ppv = null_mut();
        E_NOINTERFACE
    }
}

unsafe extern "system" fn ds_add_ref(this: *mut DropSourceObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn ds_release(this: *mut DropSourceObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this));
    }
    prev.saturating_sub(1)
}

unsafe extern "system" fn ds_query_continue(_this: *mut DropSourceObj, f_escape_pressed: i32, grf_key_state: u32) -> i32 {
    if f_escape_pressed != 0 {
        return DRAGDROP_S_CANCEL;
    }
    if (grf_key_state & MK_LBUTTON) == 0 {
        return DRAGDROP_S_DROP;
    }
    S_OK
}

unsafe extern "system" fn ds_give_feedback(_this: *mut DropSourceObj, _dw_effect: u32) -> i32 {
    DRAGDROP_S_USEDEFAULTCURSORS
}

static DROP_SOURCE_VTBL: DropSourceVtbl = DropSourceVtbl {
    query_interface: ds_qi,
    add_ref: ds_add_ref,
    release: ds_release,
    query_continue_drag: ds_query_continue,
    give_feedback: ds_give_feedback,
};

// ---------------------------------------------------------------------------
// IDataObject implementation (serves CF_HDROP)
// ---------------------------------------------------------------------------

#[repr(C)]
struct DataObjectVtbl {
    query_interface: unsafe extern "system" fn(*mut DataObjectObj, *const GUID, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut DataObjectObj) -> u32,
    release: unsafe extern "system" fn(*mut DataObjectObj) -> u32,
    get_data: unsafe extern "system" fn(*mut DataObjectObj, *const FormatEtc, *mut StgMedium) -> i32,
    get_data_here: unsafe extern "system" fn(*mut DataObjectObj, *const FormatEtc, *mut StgMedium) -> i32,
    query_get_data: unsafe extern "system" fn(*mut DataObjectObj, *const FormatEtc) -> i32,
    get_canonical_format_etc: unsafe extern "system" fn(*mut DataObjectObj, *const FormatEtc, *mut FormatEtc) -> i32,
    set_data: unsafe extern "system" fn(*mut DataObjectObj, *const FormatEtc, *const StgMedium, i32) -> i32,
    enum_format_etc: unsafe extern "system" fn(*mut DataObjectObj, u32, *mut *mut c_void) -> i32,
    d_advise: unsafe extern "system" fn(*mut DataObjectObj, *const FormatEtc, u32, *mut c_void, *mut u32) -> i32,
    d_unadvise: unsafe extern "system" fn(*mut DataObjectObj, u32) -> i32,
    enum_d_advise: unsafe extern "system" fn(*mut DataObjectObj, *mut *mut c_void) -> i32,
}

#[repr(C)]
struct DataObjectObj {
    vtbl: *const DataObjectVtbl,
    refs: AtomicU32,
    paths: Vec<PathBuf>,
}

unsafe extern "system" fn do_qi(this: *mut DataObjectObj, riid: *const GUID, ppv: *mut *mut c_void) -> i32 {
    if ppv.is_null() || riid.is_null() {
        return E_POINTER;
    }
    let iid = &*riid;
    if guid_eq(iid, &IID_IUNKNOWN) || guid_eq(iid, &IID_IDATAOBJECT) {
        *ppv = this as *mut c_void;
        do_add_ref(this);
        S_OK
    } else {
        *ppv = null_mut();
        E_NOINTERFACE
    }
}

unsafe extern "system" fn do_add_ref(this: *mut DataObjectObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn do_release(this: *mut DataObjectObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this));
    }
    prev.saturating_sub(1)
}

unsafe extern "system" fn do_get_data(this: *mut DataObjectObj, fe: *const FormatEtc, med: *mut StgMedium) -> i32 {
    if fe.is_null() || med.is_null() {
        return E_POINTER;
    }
    if !is_hdrop_request(&*fe) {
        return DV_E_FORMATETC;
    }
    let hglobal = build_hdrop(&(*this).paths);
    if hglobal.is_null() {
        return DV_E_FORMATETC;
    }
    (*med).tymed = TYMED_HGLOBAL;
    (*med).hglobal = hglobal;
    (*med).punk_for_release = null_mut();
    S_OK
}

unsafe extern "system" fn do_get_data_here(_this: *mut DataObjectObj, _fe: *const FormatEtc, _med: *mut StgMedium) -> i32 {
    E_NOTIMPL
}

unsafe extern "system" fn do_query_get_data(_this: *mut DataObjectObj, fe: *const FormatEtc) -> i32 {
    if fe.is_null() {
        return E_POINTER;
    }
    if is_hdrop_request(&*fe) { S_OK } else { DV_E_FORMATETC }
}

unsafe extern "system" fn do_get_canonical(_this: *mut DataObjectObj, _in_fe: *const FormatEtc, out_fe: *mut FormatEtc) -> i32 {
    if !out_fe.is_null() {
        (*out_fe).ptd = null_mut();
    }
    0x0004_0130 // DATA_S_SAMEFORMATETC
}

unsafe extern "system" fn do_set_data(_this: *mut DataObjectObj, _fe: *const FormatEtc, _med: *const StgMedium, _release: i32) -> i32 {
    E_NOTIMPL
}

unsafe extern "system" fn do_enum_format_etc(_this: *mut DataObjectObj, dir: u32, pp_enum: *mut *mut c_void) -> i32 {
    if pp_enum.is_null() {
        return E_POINTER;
    }
    if dir == 1 /* DATADIR_GET */ {
        let fmt = hdrop_formatetc();
        SHCreateStdEnumFmtEtc(1, &fmt, pp_enum)
    } else {
        *pp_enum = null_mut();
        E_NOTIMPL
    }
}

unsafe extern "system" fn do_d_advise(_this: *mut DataObjectObj, _fe: *const FormatEtc, _advf: u32, _sink: *mut c_void, _conn: *mut u32) -> i32 {
    0x8004_0003u32 as i32 // OLE_E_ADVISENOTSUPPORTED
}

unsafe extern "system" fn do_d_unadvise(_this: *mut DataObjectObj, _conn: u32) -> i32 {
    0x8004_0003u32 as i32
}

unsafe extern "system" fn do_enum_d_advise(_this: *mut DataObjectObj, pp_enum: *mut *mut c_void) -> i32 {
    if !pp_enum.is_null() {
        *pp_enum = null_mut();
    }
    0x8004_0003u32 as i32
}

static DATA_OBJECT_VTBL: DataObjectVtbl = DataObjectVtbl {
    query_interface: do_qi,
    add_ref: do_add_ref,
    release: do_release,
    get_data: do_get_data,
    get_data_here: do_get_data_here,
    query_get_data: do_query_get_data,
    get_canonical_format_etc: do_get_canonical,
    set_data: do_set_data,
    enum_format_etc: do_enum_format_etc,
    d_advise: do_d_advise,
    d_unadvise: do_d_unadvise,
    enum_d_advise: do_enum_d_advise,
};

/// Start a real system OLE drag-and-drop operation for `paths`.
/// Returns `true` if a drop succeeded (and `DROPEFFECT_MOVE` if it was moved).
pub unsafe fn start_drag(paths: &[PathBuf]) -> (bool, bool) {
    if paths.is_empty() {
        return (false, false);
    }
    let _ = OleInitialize(null_mut());
    let data_obj = Box::into_raw(Box::new(DataObjectObj {
        vtbl: &DATA_OBJECT_VTBL,
        refs: AtomicU32::new(1),
        paths: paths.to_vec(),
    }));
    let drop_src = Box::into_raw(Box::new(DropSourceObj {
        vtbl: &DROP_SOURCE_VTBL,
        refs: AtomicU32::new(1),
    }));
    let mut effect: u32 = 0;
    let hr = DoDragDrop(
        data_obj as *mut c_void,
        drop_src as *mut c_void,
        DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK,
        &mut effect,
    );
    do_release(data_obj);
    ds_release(drop_src);
    let _ = S_FALSE;
    (hr == DRAGDROP_S_DROP, (effect & DROPEFFECT_MOVE) != 0)
}
