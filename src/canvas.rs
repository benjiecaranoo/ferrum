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

/// Tint a BGRA backdrop with an RGB colour wash and subtle acrylic grain.
/// Returns a fresh BGRA buffer with the same dimensions (alpha untouched).
pub fn tint_grain(src: &[u8], width: i32, height: i32, tint: (u8, u8, u8), strength: f32) -> Vec<u8> {
    let pixels = (width.max(0) as usize) * (height.max(0) as usize);
    let mut dst = vec![0u8; pixels * 4];
    if src.len() >= pixels * 4 && pixels > 0 {
        tint_grain_into(src, &mut dst, width, height, tint, strength);
    }
    dst
}

fn tint_grain_into(
    src: &[u8],
    dst: &mut [u8],
    width: i32,
    height: i32,
    tint: (u8, u8, u8),
    strength: f32,
) {
    let pixels = (width.max(0) as usize) * (height.max(0) as usize);
    if src.len() < pixels * 4 || dst.len() < pixels * 4 || pixels == 0 {
        return;
    }
    let strength = strength.clamp(0.0, 1.0);
    let inv = 1.0 - strength;
    let (tr, tg, tb) = (tint.0 as f32, tint.1 as f32, tint.2 as f32);
    let w = width as usize;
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
        let dst = std::slice::from_raw_parts_mut(self.bits, pixels * 4);
        tint_grain_into(src, dst, self.width, self.height, tint, strength);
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
                // Uniform 1px inner stroke centered at d = -0.55 so curved corners
                // keep the exact same brightness as straight edges when masked.
                let outer = (0.15 - d).clamp(0.0, 1.0);
                let inner = (-1.05 - d).clamp(0.0, 1.0);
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
                    if px >= x0 - 1.0 && px <= x1 + 1.0 && py >= y0 - 1.0 && py <= y1 + 1.0 {
                        let min_dim = (x1 - x0).min(y1 - y0).max(1.0);
                        let rad_c = r.min(min_dim * 0.5);
                        let d = Self::round_rect_sdf(px, py, x0, y0, x1, y1, rad_c);
                        let cov = (0.5 - d).clamp(0.0, 1.0);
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

    /// Paint a fully **solid** (opaque) popup surface. No screen capture, no blur,
    /// no translucency: Lumina 11 uses solid obsidian (#181E2C), other themes use
    /// the theme panel colour. A crisp 1 px rim follows the corner radius.
    /// (Signature kept so every popup keeps calling the same entry point.)
    pub unsafe fn paint_acrylic_panel(
        &mut self,
        _hwnd: HWND,
        rect: &RECT,
        corner: i32,
        _tint_dark: f32,
        _tint_light: f32,
    ) {
        let th = crate::theme::current();
        let solid = if crate::theme::is_aether_active() {
            rgb(24, 30, 44)
        } else {
            th.panel_bg
        };
        crate::util::fill_panel(self.dc, rect, solid);
        // Opaque alpha channel so the layered window never shows through.
        for y in rect.top.max(0)..rect.bottom.min(self.height) {
            for x in rect.left.max(0)..rect.right.min(self.width) {
                self.blend_px(x, y, (solid & 0xFF) as f32, ((solid >> 8) & 0xFF) as f32, ((solid >> 16) & 0xFF) as f32, 1.0);
            }
        }
        let rc_pal = crate::theme::rim_colors();
        let rim_a = if th.light { 0.42 } else { 0.36 };
        self.stroke_round_rect_aa(rect, corner, rc_pal.rim, rim_a);
    }

    /// Paint a Windows 11 **Mica** surface: an almost opaque panel with a
    /// subtle top-to-bottom luminance gradient and a 1 px rim that follows
    /// the corner radius.
    ///
    /// Quick Settings and the Notification Center use Mica in Windows 11 â€”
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
    // Full-screen frosted backdrops (e.g. Task View) blur at a quarter of the
    // pixel count and upsample; small strips (taskbar) keep the exact path.
    let area = (width as i64) * (height as i64);
    if area >= 300_000 && radius >= 4 {
        let factor = if area >= 1_200_000 { 4 } else { 2 };
        blur_bgra_fast(&mut pixels, width, height, stride, radius, factor);
    } else {
        blur_bgra(&mut pixels, width, height, stride, radius);
    }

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

/// Fast large-surface blur: box-downsample by `factor`, blur the small
/// image, then bilinearly upsample. Visually identical for heavy frosted
/// glass but ~10x faster than blurring every full-resolution pixel.
fn blur_bgra_fast(pixels: &mut [u8], width: i32, height: i32, stride: i32, radius: i32, factor: i32) {
    let f = factor.max(2) as usize;
    let w = width as usize;
    let h = height as usize;
    let stride = stride as usize;
    if w == 0 || h == 0 || stride < w * 4 || pixels.len() < stride * h {
        return;
    }
    let sw = (w + f - 1) / f;
    let sh = (h + f - 1) / f;
    if sw == 0 || sh == 0 {
        return;
    }
    // 1) Box downsample (RGB average per block).
    let mut small = vec![0u8; sw * sh * 4];
    for sy in 0..sh {
        let y0 = sy * f;
        let y1 = (y0 + f).min(h);
        for sx in 0..sw {
            let x0 = sx * f;
            let x1 = (x0 + f).min(w);
            let (mut sb, mut sg, mut sr) = (0u32, 0u32, 0u32);
            let mut n = 0u32;
            for y in y0..y1 {
                let row = y * stride;
                for x in x0..x1 {
                    let i = row + x * 4;
                    sb += pixels[i] as u32;
                    sg += pixels[i + 1] as u32;
                    sr += pixels[i + 2] as u32;
                    n += 1;
                }
            }
            let o = (sy * sw + sx) * 4;
            let n = n.max(1);
            small[o] = (sb / n) as u8;
            small[o + 1] = (sg / n) as u8;
            small[o + 2] = (sr / n) as u8;
            small[o + 3] = 255;
        }
    }
    // 2) Blur the small image with the scaled radius.
    blur_bgra(
        &mut small,
        sw as i32,
        sh as i32,
        (sw * 4) as i32,
        (radius / f as i32).max(1),
    );
    // 3) Bilinear upsample back to full resolution (fixed-point 8-bit weights).
    let mut xs: Vec<(usize, usize, u32)> = Vec::with_capacity(w);
    for x in 0..w {
        let fx = ((x as f32 + 0.5) / f as f32 - 0.5).clamp(0.0, (sw - 1) as f32);
        let x0 = fx.floor() as usize;
        let x1 = (x0 + 1).min(sw - 1);
        let wx = ((fx - x0 as f32) * 256.0) as u32;
        xs.push((x0, x1, wx));
    }
    for y in 0..h {
        let fy = ((y as f32 + 0.5) / f as f32 - 0.5).clamp(0.0, (sh - 1) as f32);
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let wy = ((fy - y0 as f32) * 256.0) as u32;
        let row0 = y0 * sw;
        let row1 = y1 * sw;
        let dst_row = y * stride;
        for x in 0..w {
            let (x0, x1, wx) = xs[x];
            let i00 = (row0 + x0) * 4;
            let i10 = (row0 + x1) * 4;
            let i01 = (row1 + x0) * 4;
            let i11 = (row1 + x1) * 4;
            let w00 = (256 - wx) * (256 - wy);
            let w10 = wx * (256 - wy);
            let w01 = (256 - wx) * wy;
            let w11 = wx * wy;
            let d = dst_row + x * 4;
            for c in 0..3 {
                let v = (small[i00 + c] as u32 * w00
                    + small[i10 + c] as u32 * w10
                    + small[i01 + c] as u32 * w01
                    + small[i11 + c] as u32 * w11
                    + 32768)
                    >> 16;
                pixels[d + c] = v.min(255) as u8;
            }
        }
    }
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
