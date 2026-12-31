use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::rgb;

/// A 32-bit top-down DIB we can draw into with plain GDI and then hand to
/// `UpdateLayeredWindow`, which is what gives the bar its per-pixel shape.
pub struct Canvas {
    pub dc: HDC,
    pub bitmap: HBITMAP,
    pub bits: *mut u8,
    pub width: i32,
    pub height: i32,
    pub stride: i32,
}

impl Canvas {
    pub unsafe fn new(width: i32, height: i32) -> Option<Canvas> {
        if width <= 0 || height <= 0 {
            return None;
        }
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = width;
        bmi.bmiHeader.biHeight = -height; // top-down
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;

        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let bitmap = CreateDIBSection(
            std::ptr::null_mut(),
            &bmi,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        if bitmap.is_null() || bits.is_null() {
            return None;
        }

        let dc = CreateCompatibleDC(std::ptr::null_mut());
        if dc.is_null() {
            DeleteObject(bitmap as HGDIOBJ);
            return None;
        }
        SelectObject(dc, bitmap as HGDIOBJ);

        let stride = width * 4;
        std::ptr::write_bytes(bits, 0, (stride * height) as usize);

        Some(Canvas {
            dc,
            bitmap,
            bits: bits as *mut u8,
            width,
            height,
            stride,
        })
    }

    /// Copy a BGRA buffer into the canvas with an RGB colour tint and subtle
    /// Windows 11-style acrylic micro-grain noise, used to paint the
    /// frosted-glass backdrop.
    pub unsafe fn blit_tinted(&mut self, src: &[u8], tint: (u8, u8, u8), strength: f32) {
        let pixels = (self.width * self.height) as usize;
        if src.len() < pixels * 4 {
            return;
        }
        let strength = strength.clamp(0.0, 1.0);
        let inv = 1.0 - strength;
        let (tr, tg, tb) = (tint.0 as f32, tint.1 as f32, tint.2 as f32);
        let dst = std::slice::from_raw_parts_mut(self.bits, pixels * 4);
        let w = self.width as usize;
        for p in 0..pixels {
            let i = p * 4;
            let x = (p % w) as u32;
            let y = (p / w) as u32;
            // Fast deterministic integer hash for silky acrylic grain (-1..=+1).
            let mut h = x.wrapping_mul(374761393).wrapping_add(y.wrapping_mul(668265263));
            h = (h ^ (h >> 13)).wrapping_mul(1274126177);
            h = h ^ (h >> 16);
            let grain = ((h & 0x3) as i32) - 1;

            let b = (src[i] as f32 * inv + tb * strength) as i32 + grain;
            let g = (src[i + 1] as f32 * inv + tg * strength) as i32 + grain;
            let r = (src[i + 2] as f32 * inv + tr * strength) as i32 + grain;
            dst[i] = b.clamp(0, 255) as u8;
            dst[i + 1] = g.clamp(0, 255) as u8;
            dst[i + 2] = r.clamp(0, 255) as u8;
        }
    }

    /// Blend a single pixel in 0x00BBGGRR format with coverage `a` (0..=1).
    #[inline]
    unsafe fn blend_px(&mut self, x: i32, y: i32, r: f32, g: f32, b: f32, a: f32) {
        if x < 0 || y < 0 || x >= self.width || y >= self.height || a <= 0.0 {
            return;
        }
        let a = a.clamp(0.0, 1.0);
        let inv = 1.0 - a;
        let idx = (y * self.stride + x * 4) as usize;
        let ptr = self.bits.add(idx);
        *ptr = (*ptr as f32 * inv + b * a).clamp(0.0, 255.0) as u8;
        *ptr.add(1) = (*ptr.add(1) as f32 * inv + g * a).clamp(0.0, 255.0) as u8;
        *ptr.add(2) = (*ptr.add(2) as f32 * inv + r * a).clamp(0.0, 255.0) as u8;
    }

    /// Signed distance from pixel centre to a rounded rectangle.
    #[inline]
    fn round_rect_sdf(px: f32, py: f32, left: f32, top: f32, right: f32, bottom: f32, radius: f32) -> f32 {
        let cx = (left + right) * 0.5;
        let cy = (top + bottom) * 0.5;
        let hx = (right - left) * 0.5;
        let hy = (bottom - top) * 0.5;
        let r = radius.min(hx).min(hy).max(0.0);
        let qx = (px - cx).abs() - (hx - r);
        let qy = (py - cy).abs() - (hy - r);
        let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
        let inside = qx.max(qy).min(0.0);
        outside + inside - r
    }

    /// Alpha-blended, anti-aliased rounded rectangle filled directly into the
    /// canvas so the frosted-glass backdrop stays visible underneath.
    pub unsafe fn blend_round_rect(&mut self, rect: &RECT, radius: i32, color: u32, alpha: f32) {
        if alpha <= 0.0 || rect.right <= rect.left || rect.bottom <= rect.top {
            return;
        }
        let r = (color & 0xFF) as f32;
        let g = ((color >> 8) & 0xFF) as f32;
        let b = ((color >> 16) & 0xFF) as f32;
        let min_dim = (rect.right - rect.left).min(rect.bottom - rect.top).max(1);
        // A radius never exceeds half the shorter side, but it is otherwise
        // honoured: Windows 11 rounds every card, tile and hover highlight.
        let rad = (radius.max(0) as f32).min(min_dim as f32 / 2.0);
        let l = rect.left as f32;
        let t = rect.top as f32;
        let ri = rect.right as f32;
        let bo = rect.bottom as f32;
        let x0 = rect.left.max(0);
        let x1 = rect.right.min(self.width);
        let y0 = rect.top.max(0);
        let y1 = rect.bottom.min(self.height);
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            for x in x0..x1 {
                let d = Self::round_rect_sdf(x as f32 + 0.5, py, l, t, ri, bo, rad);
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend_px(x, y, r, g, b, alpha * cov);
                }
            }
        }
    }

    /// Alpha-blended, anti-aliased 1 px inner rim border around a rounded rect.
    pub unsafe fn stroke_round_rect_aa(&mut self, rect: &RECT, radius: i32, color: u32, alpha: f32) {
        if alpha <= 0.0 || rect.right <= rect.left || rect.bottom <= rect.top {
            return;
        }
        let r = (color & 0xFF) as f32;
        let g = ((color >> 8) & 0xFF) as f32;
        let b = ((color >> 16) & 0xFF) as f32;
        let min_dim = (rect.right - rect.left).min(rect.bottom - rect.top).max(1);
        let rad = (radius.max(0) as f32).min(min_dim as f32 / 2.0);
        let l = rect.left as f32;
        let t = rect.top as f32;
        let ri = rect.right as f32;
        let bo = rect.bottom as f32;
        let x0 = rect.left.max(0);
        let x1 = rect.right.min(self.width);
        let y0 = rect.top.max(0);
        let y1 = rect.bottom.min(self.height);
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            for x in x0..x1 {
                let d = Self::round_rect_sdf(x as f32 + 0.5, py, l, t, ri, bo, rad);
                // Band from d = -1.0 to d = 0.0 (inner 1 px stroke).
                let outer = (0.5 - d).clamp(0.0, 1.0);
                let inner = (-0.5 - d).clamp(0.0, 1.0);
                let cov = (outer - inner).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend_px(x, y, r, g, b, alpha * cov);
                }
            }
        }
    }

    /// Alpha-blended 1 px horizontal line (for top taskbar hairline border).
    pub unsafe fn blend_hline(&mut self, x0: i32, x1: i32, y: i32, color: u32, alpha: f32) {
        if y < 0 || y >= self.height || alpha <= 0.0 {
            return;
        }
        let r = (color & 0xFF) as f32;
        let g = ((color >> 8) & 0xFF) as f32;
        let b = ((color >> 16) & 0xFF) as f32;
        for x in x0.max(0)..x1.min(self.width) {
            self.blend_px(x, y, r, g, b, alpha);
        }
    }

    /// Alpha-blended 1 px vertical line (for Show Desktop hover divider).
    pub unsafe fn blend_vline(&mut self, x: i32, y0: i32, y1: i32, color: u32, alpha: f32) {
        if x < 0 || x >= self.width || alpha <= 0.0 {
            return;
        }
        let r = (color & 0xFF) as f32;
        let g = ((color >> 8) & 0xFF) as f32;
        let b = ((color >> 16) & 0xFF) as f32;
        for y in y0.max(0)..y1.min(self.height) {
            self.blend_px(x, y, r, g, b, alpha);
        }
    }

    /// Blend a premultiplied BGRA icon (square, `size` px per side) over the
    /// canvas at (x, y).
    pub unsafe fn blend_icon(&mut self, icon: &[u8], size: i32, x: i32, y: i32) {
        self.blend_bitmap(icon, size, size, x, y);
    }

    /// Blend a premultiplied BGRA icon clipped vertically to `clip_top..clip_bottom`
    /// (since GDI `IntersectClipRect` does not clip direct pixel writes).
    pub unsafe fn blend_icon_clipped(
        &mut self,
        icon: &[u8],
        size: i32,
        x: i32,
        y: i32,
        clip_top: i32,
        clip_bottom: i32,
    ) {
        if size <= 0 || icon.len() < (size as usize * size as usize * 4) {
            return;
        }
        let w = size as usize;
        let top = clip_top.max(0);
        let bottom = clip_bottom.min(self.height);
        for row in 0..size {
            let dy = y + row;
            if dy < top || dy >= bottom {
                continue;
            }
            for col in 0..size {
                let dx = x + col;
                if dx < 0 || dx >= self.width {
                    continue;
                }
                let s = (row as usize * w + col as usize) * 4;
                let a = icon[s + 3] as u32;
                if a == 0 {
                    continue;
                }
                let d = dy as usize * self.stride as usize + dx as usize * 4;
                let dst = std::slice::from_raw_parts_mut(self.bits.add(d), 4);
                let inv = 255 - a;
                for c in 0..3 {
                    let v = icon[s + c] as u32 + (dst[c] as u32 * inv + 127) / 255;
                    dst[c] = v.min(255) as u8;
                }
            }
        }
    }

    /// Blend a premultiplied BGRA bitmap of `width` x `height` pixels over the
    /// canvas with its top-left corner at (x, y). The canvas alpha is fixed
    /// later by `apply_shape`, so only the colour channels are composited.
    pub unsafe fn blend_bitmap(&mut self, src: &[u8], width: i32, height: i32, x: i32, y: i32) {
        if width <= 0 || height <= 0 || src.len() < (width as usize * height as usize * 4) {
            return;
        }
        let w = width as usize;
        for row in 0..height {
            let dy = y + row;
            if dy < 0 || dy >= self.height {
                continue;
            }
            for col in 0..width {
                let dx = x + col;
                if dx < 0 || dx >= self.width {
                    continue;
                }
                let s = (row as usize * w + col as usize) * 4;
                let a = src[s + 3] as u32;
                if a == 0 {
                    continue;
                }
                let d = dy as usize * self.stride as usize + dx as usize * 4;
                let dst = std::slice::from_raw_parts_mut(self.bits.add(d), 4);
                let inv = 255 - a;
                for c in 0..3 {
                    let v = src[s + c] as u32 + (dst[c] as u32 * inv + 127) / 255;
                    dst[c] = v.min(255) as u8;
                }
            }
        }
    }

    /// Mask the canvas into a crisp flat rectangle and apply a global alpha.
    pub unsafe fn apply_shape(&mut self, _corner: i32, alpha: u8) {
        let radius = 0;
        for y in 0..self.height {
            for x in 0..self.width {
                let mut coverage = 1.0f32;
                if radius > 0 {
                    let dx = if x < radius {
                        radius - x
                    } else if x >= self.width - radius {
                        x - (self.width - 1 - radius)
                    } else {
                        0
                    };
                    let dy = if y < radius { radius - y } else { 0 };
                    if dx > 0 && dy > 0 {
                        let d = ((dx * dx + dy * dy) as f32).sqrt();
                        coverage = (radius as f32 - d + 0.5).clamp(0.0, 1.0);
                    }
                }
                let a = (alpha as f32 * coverage).round() as u8;
                let offset = (y * self.stride + x * 4) as usize;
                let dst = std::slice::from_raw_parts_mut(self.bits, (self.stride * self.height) as usize);
                dst[offset + 3] = a;
            }
        }
    }

    /// Clip the layered canvas to a centered floating rounded pill capsule
    /// (macOS Dock style). Pixels outside the pill become 100% transparent
    /// (and click-through via UpdateLayeredWindow), while edges are anti-aliased.
    pub unsafe fn apply_pill_mask(&mut self, pill: &RECT, radius: i32, alpha: u8) {
        let r = radius.max(1) as f32;
        let x0 = pill.left as f32;
        let y0 = pill.top as f32;
        let x1 = pill.right as f32;
        let y1 = pill.bottom as f32;
        let dst = std::slice::from_raw_parts_mut(self.bits, (self.stride * self.height) as usize);
        for y in 0..self.height {
            let py = y as f32 + 0.5;
            for x in 0..self.width {
                let px = x as f32 + 0.5;
                let offset = (y * self.stride + x * 4) as usize;
                // Signed distance to rounded rect
                let cx = ((x0 + r).max(px)).min(x1 - r);
                let cy = ((y0 + r).max(py)).min(y1 - r);
                let cov = if px >= x0 && px <= x1 && py >= y0 && py <= y1 {
                    let dx = (px - cx).abs();
                    let dy = (py - cy).abs();
                    if dx > 0.0 && dy > 0.0 {
                        let d = (dx * dx + dy * dy).sqrt();
                        (r - d + 0.5).clamp(0.0, 1.0)
                    } else {
                        1.0
                    }
                } else {
                    0.0
                };
                if cov <= 0.001 {
                    dst[offset] = 0;
                    dst[offset + 1] = 0;
                    dst[offset + 2] = 0;
                    dst[offset + 3] = 0;
                } else {
                    let a = (alpha as f32 * cov).round() as u8;
                    let scale = a as f32 / 255.0;
                    dst[offset] = (dst[offset] as f32 * scale).round() as u8;
                    dst[offset + 1] = (dst[offset + 1] as f32 * scale).round() as u8;
                    dst[offset + 2] = (dst[offset + 2] as f32 * scale).round() as u8;
                    dst[offset + 3] = a;
                }
            }
        }
    }

    /// Clip the layered canvas to multiple separate anti-aliased rounded glass
    /// islands (Ferrum Triple-Island style). Areas between islands are 100%
    /// transparent and click-through.
    pub unsafe fn apply_multi_pill_mask(&mut self, pills: &[RECT], radius: i32, alpha: u8) {
        let r = radius.max(1) as f32;
        let dst = std::slice::from_raw_parts_mut(self.bits, (self.stride * self.height) as usize);
        let mut min_x = self.width;
        let mut max_x = 0i32;
        for p in pills {
            if p.right > p.left {
                min_x = min_x.min(p.left.max(0));
                max_x = max_x.max(p.right.min(self.width));
            }
        }
        if min_x >= max_x {
            dst.fill(0);
            return;
        }
        let w = self.width;
        for y in 0..self.height {
            let py = y as f32 + 0.5;
            let row_off = (y * self.stride) as usize;
            if min_x > 0 {
                dst[row_off..row_off + (min_x as usize) * 4].fill(0);
            }
            if max_x < w {
                dst[row_off + (max_x as usize) * 4..row_off + (w as usize) * 4].fill(0);
            }
            for x in min_x..max_x {
                let px = x as f32 + 0.5;
                let offset = row_off + (x * 4) as usize;
                let mut best = 0.0f32;
                for pill in pills {
                    let x0 = pill.left as f32;
                    let y0 = pill.top as f32;
                    let x1 = pill.right as f32;
                    let y1 = pill.bottom as f32;
                    if px >= x0 && px <= x1 && py >= y0 && py <= y1 {
                        let cx = ((x0 + r).max(px)).min(x1 - r);
                        let cy = ((y0 + r).max(py)).min(y1 - r);
                        let dx = (px - cx).abs();
                        let dy = (py - cy).abs();
                        let cov = if dx > 0.0 && dy > 0.0 {
                            (r - (dx * dx + dy * dy).sqrt() + 0.5).clamp(0.0, 1.0)
                        } else {
                            1.0
                        };
                        if cov > best {
                            best = cov;
                            if best >= 1.0 {
                                break;
                            }
                        }
                    }
                }
                if best <= 0.001 {
                    dst[offset] = 0;
                    dst[offset + 1] = 0;
                    dst[offset + 2] = 0;
                    dst[offset + 3] = 0;
                } else {
                    let a = (alpha as f32 * best).round() as u8;
                    let scale = a as f32 / 255.0;
                    dst[offset] = (dst[offset] as f32 * scale).round() as u8;
                    dst[offset + 1] = (dst[offset + 1] as f32 * scale).round() as u8;
                    dst[offset + 2] = (dst[offset + 2] as f32 * scale).round() as u8;
                    dst[offset + 3] = a;
                }
            }
        }
    }

    /// Paint an authentic Windows 11 Fluent 2 Acrylic surface behind a popup
    /// panel: cached blurred screen capture (zero re-blur on hover/typing/drag),
    /// subtle theme tint + silky grain, and a crisp 1 px translucent outer rim border.
    pub unsafe fn paint_acrylic_panel(
        &mut self,
        hwnd: HWND,
        rect: &RECT,
        corner: i32,
        tint_dark: f32,
        tint_light: f32,
    ) {
        use std::cell::RefCell;
        use std::collections::HashMap;
        use windows_sys::Win32::System::SystemInformation::GetTickCount64;

        struct CachedBlur {
            left: i32,
            top: i32,
            w: i32,
            h: i32,
            at_ms: u64,
            pixels: Vec<u8>,
        }
        thread_local! {
            static ACRYLIC_CACHE: RefCell<HashMap<usize, CachedBlur>> = RefCell::new(HashMap::new());
        }

        let th = crate::theme::current();
        let mut wr: RECT = std::mem::zeroed();
        GetWindowRect(hwnd, &mut wr);
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        let key = hwnd as usize;
        let now = GetTickCount64();

        let strength = if th.light { tint_light } else { tint_dark };
        let used_cache = ACRYLIC_CACHE.with(|c| {
            let map = c.borrow();
            if let Some(entry) = map.get(&key) {
                if entry.left == wr.left
                    && entry.top == wr.top
                    && entry.w == width
                    && entry.h == height
                    && now.saturating_sub(entry.at_ms) < 2500
                {
                    self.blit_tinted(&entry.pixels, th.bar_tint, strength);
                    return true;
                }
            }
            false
        });

        if !used_cache {
            if let Some(blurred) = capture_blurred(wr.left, wr.top, width, height, 20) {
                self.blit_tinted(&blurred, th.bar_tint, strength);
                ACRYLIC_CACHE.with(|c| {
                    let mut map = c.borrow_mut();
                    if map.len() > 12 {
                        map.clear();
                    }
                    map.insert(
                        key,
                        CachedBlur {
                            left: wr.left,
                            top: wr.top,
                            w: width,
                            h: height,
                            at_ms: now,
                            pixels: blurred,
                        },
                    );
                });
            } else {
                crate::util::fill_panel(self.dc, rect, th.panel_bg);
            }
        }
        // Dynamic Ferrum edge rim (Forged Rust / Cool Ice / Midnight Gold / Emerald).
        let rc_pal = crate::theme::rim_colors();
        let wash_a = if th.light { 0.06 } else { 0.035 };
        self.blend_round_rect(rect, corner, rc_pal.sheen, wash_a);
        let rim_a = if th.light { 0.42 } else { 0.36 };
        self.stroke_round_rect_aa(rect, corner, rc_pal.rim, rim_a);
    }

    /// Paint a Windows 11 **Mica** surface: an almost opaque panel with a
    /// subtle top-to-bottom luminance gradient and a 1 px rim that follows
    /// the corner radius.
    ///
    /// Quick Settings and the Notification Center use Mica in Windows 11 —
    /// unlike the Start menu's acrylic, they never show the content that is
    /// behind them.
    pub unsafe fn paint_mica_panel(&mut self, rect: &RECT, corner: i32) {
        let th = crate::theme::current();
        let top = if th.light { rgb(250, 251, 254) } else { rgb(29, 32, 39) };
        let bottom = if th.light { rgb(240, 243, 248) } else { rgb(21, 23, 28) };
        let h = (rect.bottom - rect.top).max(1);
        for y in rect.top.max(0)..rect.bottom.min(self.height) {
            let t = (y - rect.top) as f32 / (h as f32 - 1.0).max(1.0);
            let c = crate::util::mix(top, bottom, t);
            let r = (c & 0xFF) as f32;
            let g = ((c >> 8) & 0xFF) as f32;
            let b = ((c >> 16) & 0xFF) as f32;
            for x in rect.left.max(0)..rect.right.min(self.width) {
                self.blend_px(x, y, r, g, b, 1.0);
            }
        }
        // Dynamic Ferrum Mica edge rim.
        let rc_pal = crate::theme::rim_colors();
        let wash_a = if th.light { 0.06 } else { 0.035 };
        self.blend_round_rect(rect, corner, rc_pal.sheen, wash_a);
        let rim_a = if th.light { 0.42 } else { 0.36 };
        self.stroke_round_rect_aa(rect, corner, rc_pal.rim, rim_a);
    }

    /// Push the canvas onto the screen at the given window position.
    pub unsafe fn present(&self, hwnd: HWND, x: i32, y: i32, constant_alpha: u8) {
        let screen = GetDC(std::ptr::null_mut());
        if screen.is_null() {
            return;
        }
        let dst = POINT { x, y };
        let size = SIZE {
            cx: self.width,
            cy: self.height,
        };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: constant_alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        UpdateLayeredWindow(
            hwnd,
            screen,
            &dst,
            &size,
            self.dc,
            &src,
            0,
            &blend,
            ULW_ALPHA,
        );
        ReleaseDC(std::ptr::null_mut(), screen);
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            DeleteDC(self.dc);
            DeleteObject(self.bitmap as HGDIOBJ);
        }
    }
}

/// Capture the screen region behind the bar and blur it, so the taskbar shows
/// a real frosted-glass effect instead of a flat colour.
pub unsafe fn capture_blurred(
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    radius: i32,
) -> Option<Vec<u8>> {
    if width <= 0 || height <= 0 {
        return None;
    }
    let screen = GetDC(std::ptr::null_mut());
    if screen.is_null() {
        return None;
    }

    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = width;
    bmi.bmiHeader.biHeight = -height;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;

    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let bitmap = CreateDIBSection(
        std::ptr::null_mut(),
        &bmi,
        DIB_RGB_COLORS,
        &mut bits,
        std::ptr::null_mut(),
        0,
    );
    if bitmap.is_null() || bits.is_null() {
        ReleaseDC(std::ptr::null_mut(), screen);
        return None;
    }
    let mem = CreateCompatibleDC(screen);
    SelectObject(mem, bitmap as HGDIOBJ);

    // CAPTUREBLT keeps layered windows in the grab.
    BitBlt(
        mem,
        0,
        0,
        width,
        height,
        screen,
        x,
        y,
        SRCCOPY | CAPTUREBLT,
    );

    let stride = width * 4;
    let mut pixels = std::slice::from_raw_parts(bits as *const u8, (stride * height) as usize).to_vec();
    blur_bgra(&mut pixels, width, height, stride, radius);

    DeleteDC(mem);
    DeleteObject(bitmap as HGDIOBJ);
    ReleaseDC(std::ptr::null_mut(), screen);
    Some(pixels)
}


/// Capture a thin strip just above the bar and smear it across the bar's
/// height. That is what a real acrylic backdrop does, and it avoids showing
/// unrelated shapes from the desktop.
pub unsafe fn capture_smeared(
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    radius: i32,
) -> Option<Vec<u8>> {
    if width <= 0 || height <= 0 {
        return None;
    }
    // Grab a band of screen directly above the bar (as tall as the bar, up to
    // 32 px), blur it hard, then mirror it downwards. Mirroring keeps colours
    // continuous at the bar's top edge, so the glass reads as a soft blurred
    // backdrop rather than vertical streaks.
    let rows = height.min(32).max(3) as usize;
    let strip = capture_blurred(x, y - rows as i32, width, rows as i32, radius)?;

    let stride = (width * 4) as usize;
    let mut out = vec![0u8; stride * height as usize];
    for row in 0..height as usize {
        let idx = row % (rows * 2);
        let src_row = if idx < rows { rows - 1 - idx } else { idx - rows };
        let src_start = src_row * stride;
        let dst_start = row * stride;
        out[dst_start..dst_start + stride].copy_from_slice(&strip[src_start..src_start + stride]);
    }
    Some(out)
}

/// Two-pass separable box blur over a BGRA buffer, approximating a smooth
/// Gaussian blur in O(n) using prefix sums.
fn blur_bgra(pixels: &mut [u8], width: i32, height: i32, stride: i32, radius: i32) {
    let radius = radius.max(1) as usize;
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 {
        return;
    }
    let stride = stride as usize;
    let mut temp = vec![0u8; pixels.len()];
    let mut prefix = vec![0u32; w.max(h) + 1];

    for _pass in 0..2 {
        temp.copy_from_slice(pixels);
        // Horizontal pass.
        for y in 0..h {
            let row = y * stride;
            for c in 0..3 {
                prefix[0] = 0;
                for x in 0..w {
                    prefix[x + 1] = prefix[x] + temp[row + x * 4 + c] as u32;
                }
                for x in 0..w {
                    let lo = x.saturating_sub(radius);
                    let hi = (x + radius + 1).min(w);
                    let count = (hi - lo) as u32;
                    pixels[row + x * 4 + c] = ((prefix[hi] - prefix[lo]) / count.max(1)) as u8;
                }
            }
        }

        // Vertical pass.
        for x in 0..w {
            for c in 0..3 {
                prefix[0] = 0;
                for y in 0..h {
                    prefix[y + 1] = prefix[y] + pixels[y * stride + x * 4 + c] as u32;
                }
                for y in 0..h {
                    let lo = y.saturating_sub(radius);
                    let hi = (y + radius + 1).min(h);
                    let count = (hi - lo) as u32;
                    temp[y * stride + x * 4 + c] = ((prefix[hi] - prefix[lo]) / count.max(1)) as u8;
                }
            }
        }

        pixels.copy_from_slice(&temp);
    }
}
