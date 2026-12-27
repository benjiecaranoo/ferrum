use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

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

    /// Copy a BGRA buffer into the canvas with an RGB colour tint, used to paint
    /// the frosted-glass backdrop.
    pub unsafe fn blit_tinted(&mut self, src: &[u8], tint: (u8, u8, u8), strength: f32) {
        let pixels = (self.width * self.height) as usize;
        if src.len() < pixels * 4 {
            return;
        }
        let strength = strength.clamp(0.0, 1.0);
        let (tr, tg, tb) = (tint.0 as f32, tint.1 as f32, tint.2 as f32);
        let dst = std::slice::from_raw_parts_mut(self.bits, pixels * 4);
        for p in 0..pixels {
            let i = p * 4;
            let b = src[i] as f32;
            let g = src[i + 1] as f32;
            let r = src[i + 2] as f32;
            dst[i] = (b * (1.0 - strength) + tb * strength) as u8;
            dst[i + 1] = (g * (1.0 - strength) + tg * strength) as u8;
            dst[i + 2] = (r * (1.0 - strength) + tr * strength) as u8;
        }
    }

    /// Blend a premultiplied BGRA icon (square, `size` px per side) over the
    /// canvas at (x, y).
    pub unsafe fn blend_icon(&mut self, icon: &[u8], size: i32, x: i32, y: i32) {
        self.blend_bitmap(icon, size, size, x, y);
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

    /// Mask the canvas into a rounded rectangle and apply a global alpha.
    pub unsafe fn apply_shape(&mut self, corner: i32, alpha: u8) {
        let radius = corner.max(0);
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

/// Separable box blur over a BGRA buffer, using prefix sums so it stays O(n).
fn blur_bgra(pixels: &mut [u8], width: i32, height: i32, stride: i32, radius: i32) {
    let radius = radius.max(1) as usize;
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 {
        return;
    }
    let stride = stride as usize;

    // Horizontal pass.
    let mut temp = pixels.to_vec();
    let mut prefix = vec![0u32; w + 1];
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
