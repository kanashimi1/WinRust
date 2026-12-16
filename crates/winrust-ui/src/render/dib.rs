//! Persistent 32-bit BGRA `DIBSection` with a software SDF renderer.
//!
//! One top-down DIB per window surface, recreated only when the size changes and released
//! via [`DibSurface::release`] when the window hides. Rounded rectangles, strokes and
//! circles are anti-aliased with signed-distance fields over premultiplied BGRA; GDI text
//! (`DrawTextW`) keeps drawing into the same `HDC`, so `gdiplus.dll` is gone.

use core::ffi::c_void;
use core::mem::{size_of, zeroed};
use core::ptr::null_mut;
use core::slice;

use windows_sys::Win32::Foundation::COLORREF;
use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, HBITMAP, HDC, HGDIOBJ, SRCCOPY, SelectObject,
};

/// 8-bit RGBA colour; the DIB stores premultiplied BGRA packed in `u32`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    #[inline]
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Opaque `Rgba` from a Win32 `COLORREF` (`0x00BBGGRR`).
    #[inline]
    pub const fn opaque(colorref: COLORREF) -> Self {
        Self::from_colorref(colorref, 255)
    }

    /// `Rgba` from a `COLORREF` plus an alpha value.
    #[inline]
    pub const fn from_colorref(colorref: COLORREF, a: u8) -> Self {
        Self {
            r: (colorref & 0xFF) as u8,
            g: ((colorref >> 8) & 0xFF) as u8,
            b: ((colorref >> 16) & 0xFF) as u8,
            a,
        }
    }

    /// `Rgba` from a `0xAARRGGBB` word (the GDI+-era encoding).
    #[inline]
    pub const fn from_argb(argb: u32) -> Self {
        Self {
            a: ((argb >> 24) & 0xFF) as u8,
            r: ((argb >> 16) & 0xFF) as u8,
            g: ((argb >> 8) & 0xFF) as u8,
            b: (argb & 0xFF) as u8,
        }
    }

    /// Packs into premultiplied BGRA (`0xAARRGGBB` on little-endian x86_64).
    #[inline]
    pub const fn to_premul_bgra(self) -> u32 {
        let a = self.a as u32;
        if a == 255 {
            return (0xFFu32 << 24)
                | ((self.r as u32) << 16)
                | ((self.g as u32) << 8)
                | (self.b as u32);
        }
        if a == 0 {
            return 0;
        }
        let r = ((self.r as u32) * a + 127) / 255;
        let g = ((self.g as u32) * a + 127) / 255;
        let b = ((self.b as u32) * a + 127) / 255;
        (a << 24) | (r << 16) | (g << 8) | b
    }
}

#[inline]
fn blend_pixel(dst: u32, src: Rgba, cov: u8) -> u32 {
    let sa = (u32::from(src.a) * u32::from(cov) + 127) / 255;
    if sa == 0 {
        return dst;
    }
    if sa == 255 {
        return (0xFFu32 << 24)
            | (u32::from(src.r) << 16)
            | (u32::from(src.g) << 8)
            | u32::from(src.b);
    }

    let inv = 255 - sa;
    let da = (dst >> 24) & 0xFF;
    let dr = (dst >> 16) & 0xFF;
    let dg = (dst >> 8) & 0xFF;
    let db = dst & 0xFF;

    let out_r = ((u32::from(src.r) * sa + dr * inv + 127) / 255).min(255);
    let out_g = ((u32::from(src.g) * sa + dg * inv + 127) / 255).min(255);
    let out_b = ((u32::from(src.b) * sa + db * inv + 127) / 255).min(255);
    let out_a = (sa + (da * inv + 127) / 255).min(255);

    (out_a << 24) | (out_r << 16) | (out_g << 8) | out_b
}

#[inline]
fn rounded_box_sdf(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - (hx - r);
    let qy = (py - cy).abs() - (hy - r);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

#[inline]
fn cov_to_u8(cov: f32) -> u8 {
    (cov.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// Pure CPU canvas over a top-down 32-bit BGRA buffer; render and SDF tests need no HWND.
pub struct PixelSurface<'a> {
    pixels: &'a mut [u32],
    width: i32,
    height: i32,
}

impl<'a> PixelSurface<'a> {
    pub fn from_slice(pixels: &'a mut [u32], width: i32, height: i32) -> Option<Self> {
        if width <= 0 || height <= 0 {
            return None;
        }
        let expected = (width as usize).checked_mul(height as usize)?;
        if pixels.len() < expected {
            return None;
        }
        let slice = pixels.get_mut(..expected)?;
        Some(Self {
            pixels: slice,
            width,
            height,
        })
    }

    #[inline]
    pub const fn width(&self) -> i32 {
        self.width
    }

    #[inline]
    pub const fn height(&self) -> i32 {
        self.height
    }

    #[inline]
    pub fn clear(&mut self, color: Rgba) {
        self.pixels.fill(color.to_premul_bgra());
    }

    /// Solid rectangle (fast `slice::fill` for opaque colours).
    pub fn fill_rect(&mut self, rect: &RECT, color: Rgba) {
        let Some((x0, y0, x1, y1)) = self.clamp_rect(rect) else {
            return;
        };
        if color.a == 0 {
            return;
        }
        let stride = self.width as usize;
        let x0_u = x0 as usize;
        let x1_u = x1 as usize;

        for y in y0..y1 {
            let row_base = (y as usize) * stride;
            if let Some(span) = self.pixels.get_mut(row_base + x0_u..row_base + x1_u) {
                if color.a == 255 {
                    let packed = color.to_premul_bgra();
                    span.fill(packed);
                } else {
                    for dst in span.iter_mut() {
                        *dst = blend_pixel(*dst, color, 255);
                    }
                }
            }
        }
    }

    /// Anti-aliased rounded rectangle via SDF; middle rows fill directly, no `hypot`.
    pub fn fill_rounded_rect(&mut self, rect: &RECT, radius: f32, color: Rgba) {
        let Some((x0, y0, x1, y1)) = self.clamp_rect(rect) else {
            return;
        };
        if color.a == 0 {
            return;
        }

        let w = (rect.right - rect.left) as f32;
        let h = (rect.bottom - rect.top) as f32;
        let r = radius.clamp(0.0, 0.5 * w.min(h));
        if r <= 0.5 {
            self.fill_rect(rect, color);
            return;
        }

        let cx = rect.left as f32 + w * 0.5;
        let cy = rect.top as f32 + h * 0.5;
        let hx = w * 0.5;
        let hy = h * 0.5;

        let corner = r.ceil() as i32;
        let mid_y0 = (rect.top + corner).clamp(y0, y1);
        let mid_y1 = (rect.bottom - corner).clamp(mid_y0, y1);
        let mid_x0 = (rect.left + corner).clamp(x0, x1);
        let mid_x1 = (rect.right - corner).clamp(mid_x0, x1);

        let stride = self.width as usize;
        let opaque_packed = (color.a == 255).then_some(color.to_premul_bgra());

        for y in y0..y1 {
            let row_base = (y as usize) * stride;
            if y >= mid_y0 && y < mid_y1 {
                self.fill_span(row_base, x0, x1, color, opaque_packed);
                continue;
            }

            let py = y as f32 + 0.5;
            // Left corner arc.
            if let Some(span) = self
                .pixels
                .get_mut(row_base + x0 as usize..row_base + mid_x0 as usize)
            {
                for (dx, dst) in span.iter_mut().enumerate() {
                    let px = (x0 + dx as i32) as f32 + 0.5;
                    let dist = rounded_box_sdf(px, py, cx, cy, hx, hy, r);
                    let cov = cov_to_u8(0.5 - dist);
                    if cov > 0 {
                        *dst = blend_pixel(*dst, color, cov);
                    }
                }
            }

            // Straight run between the corners.
            self.fill_span(row_base, mid_x0, mid_x1, color, opaque_packed);

            // Right corner arc.
            if let Some(span) = self
                .pixels
                .get_mut(row_base + mid_x1 as usize..row_base + x1 as usize)
            {
                for (dx, dst) in span.iter_mut().enumerate() {
                    let px = (mid_x1 + dx as i32) as f32 + 0.5;
                    let dist = rounded_box_sdf(px, py, cx, cy, hx, hy, r);
                    let cov = cov_to_u8(0.5 - dist);
                    if cov > 0 {
                        *dst = blend_pixel(*dst, color, cov);
                    }
                }
            }
        }
    }

    /// Anti-aliased rounded rectangle outline, drawn inside `rect`.
    pub fn stroke_rounded_rect(&mut self, rect: &RECT, radius: f32, thickness: f32, color: Rgba) {
        let Some((x0, y0, x1, y1)) = self.clamp_rect(rect) else {
            return;
        };
        if color.a == 0 || thickness <= 0.0 {
            return;
        }

        let w = (rect.right - rect.left) as f32;
        let h = (rect.bottom - rect.top) as f32;
        let r = radius.clamp(0.0, 0.5 * w.min(h));
        let t = thickness.min(0.5 * w.min(h));

        let cx = rect.left as f32 + w * 0.5;
        let cy = rect.top as f32 + h * 0.5;
        let hx = w * 0.5;
        let hy = h * 0.5;

        let band_y = (r.max(t) + 1.0).ceil() as i32;
        let band_x = (t + 1.0).ceil() as i32;
        let mid_y0 = (rect.top + band_y).clamp(y0, y1);
        let mid_y1 = (rect.bottom - band_y).clamp(mid_y0, y1);
        let left_x1 = (rect.left + band_x).clamp(x0, x1);
        let right_x0 = (rect.right - band_x).clamp(left_x1, x1);

        let stride = self.width as usize;

        for y in y0..y1 {
            let py = y as f32 + 0.5;
            let row_base = (y as usize) * stride;

            if y >= mid_y0 && y < mid_y1 {
                self.stroke_sdf_span(row_base, x0, left_x1, py, cx, cy, hx, hy, r, t, color);
                self.stroke_sdf_span(row_base, right_x0, x1, py, cx, cy, hx, hy, r, t, color);
            } else {
                self.stroke_sdf_span(row_base, x0, x1, py, cx, cy, hx, hy, r, t, color);
            }
        }
    }

    /// Combined card render: fill + inner border.
    pub fn draw_rounded_card(
        &mut self,
        rect: &RECT,
        radius: f32,
        fill: Rgba,
        border_width: f32,
        border_color: Rgba,
    ) {
        self.fill_rounded_rect(rect, radius, fill);
        if border_width > 0.0 && border_color.a > 0 {
            self.stroke_rounded_rect(rect, radius, border_width, border_color);
        }
    }

    /// Anti-aliased circle via SDF (toggle knob, status dots).
    pub fn fill_circle(&mut self, cx: f32, cy: f32, radius: f32, color: Rgba) {
        if color.a == 0 || radius <= 0.0 {
            return;
        }
        let x0 = ((cx - radius - 1.0).floor() as i32).max(0);
        let y0 = ((cy - radius - 1.0).floor() as i32).max(0);
        let x1 = ((cx + radius + 1.0).ceil() as i32).min(self.width);
        let y1 = ((cy + radius + 1.0).ceil() as i32).min(self.height);
        if x0 >= x1 || y0 >= y1 {
            return;
        }

        let stride = self.width as usize;
        for y in y0..y1 {
            let dy = (y as f32 + 0.5) - cy;
            let row_base = (y as usize) * stride;
            if let Some(span) = self
                .pixels
                .get_mut(row_base + x0 as usize..row_base + x1 as usize)
            {
                for (dx, dst) in span.iter_mut().enumerate() {
                    let rx = ((x0 + dx as i32) as f32 + 0.5) - cx;
                    let dist = rx.hypot(dy) - radius;
                    let cov = cov_to_u8(0.5 - dist);
                    if cov > 0 {
                        *dst = blend_pixel(*dst, color, cov);
                    }
                }
            }
        }
    }

    #[inline]
    fn fill_span(&mut self, row_base: usize, x0: i32, x1: i32, color: Rgba, opaque: Option<u32>) {
        if x0 >= x1 {
            return;
        }
        if let Some(span) = self
            .pixels
            .get_mut(row_base + x0 as usize..row_base + x1 as usize)
        {
            if let Some(packed) = opaque {
                span.fill(packed);
            } else {
                for dst in span.iter_mut() {
                    *dst = blend_pixel(*dst, color, 255);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn stroke_sdf_span(
        &mut self,
        row_base: usize,
        x0: i32,
        x1: i32,
        py: f32,
        cx: f32,
        cy: f32,
        hx: f32,
        hy: f32,
        r: f32,
        t: f32,
        color: Rgba,
    ) {
        if x0 >= x1 {
            return;
        }
        if let Some(span) = self
            .pixels
            .get_mut(row_base + x0 as usize..row_base + x1 as usize)
        {
            for (dx, dst) in span.iter_mut().enumerate() {
                let px = (x0 + dx as i32) as f32 + 0.5;
                let dist = rounded_box_sdf(px, py, cx, cy, hx, hy, r);
                let outer = (0.5 - dist).clamp(0.0, 1.0);
                let inner = (dist + t + 0.5).clamp(0.0, 1.0);
                let cov = cov_to_u8(outer.min(inner));
                if cov > 0 {
                    *dst = blend_pixel(*dst, color, cov);
                }
            }
        }
    }

    #[inline]
    fn clamp_rect(&self, rect: &RECT) -> Option<(i32, i32, i32, i32)> {
        let x0 = rect.left.max(0);
        let y0 = rect.top.max(0);
        let x1 = rect.right.min(self.width);
        let y1 = rect.bottom.min(self.height);
        if x0 < x1 && y0 < y1 {
            Some((x0, y0, x1, y1))
        } else {
            None
        }
    }
}

/// Persistent 32-bit BGRA `DIBSection` for one window (0 bytes until `ensure_size`).
pub struct DibSurface {
    mem_dc: HDC,
    bitmap: HBITMAP,
    old_bitmap: HGDIOBJ,
    bits: *mut u32,
    width: i32,
    height: i32,
}

impl Default for DibSurface {
    fn default() -> Self {
        Self::new()
    }
}

impl DibSurface {
    pub const fn new() -> Self {
        Self {
            mem_dc: null_mut(),
            bitmap: null_mut(),
            old_bitmap: null_mut(),
            bits: null_mut(),
            width: 0,
            height: 0,
        }
    }

    #[inline]
    pub const fn width(&self) -> i32 {
        self.width
    }

    #[inline]
    pub const fn height(&self) -> i32 {
        self.height
    }

    #[inline]
    pub fn is_allocated(&self) -> bool {
        !self.bitmap.is_null() && !self.bits.is_null()
    }

    /// Ensures a `width x height` DIBSection. No-op when the size is unchanged.
    pub fn ensure_size(&mut self, width: i32, height: i32) -> bool {
        if width <= 0 || height <= 0 {
            return false;
        }
        if self.width == width && self.height == height && self.is_allocated() {
            return true;
        }

        self.release_bitmap();

        if self.mem_dc.is_null() {
            let dc = unsafe { CreateCompatibleDC(null_mut()) };
            if dc.is_null() {
                return false;
            }
            self.mem_dc = dc;
        }

        let mut bmi: BITMAPINFO = unsafe { zeroed() };
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            // Negative height = top-down rows (y = 0 at the top).
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };

        let mut raw_bits: *mut c_void = null_mut();
        let bmp = unsafe {
            CreateDIBSection(
                self.mem_dc,
                &bmi,
                DIB_RGB_COLORS,
                &mut raw_bits,
                null_mut(),
                0,
            )
        };
        if bmp.is_null() || raw_bits.is_null() {
            if !bmp.is_null() {
                unsafe {
                    let _ = DeleteObject(bmp);
                }
            }
            return false;
        }

        let old = unsafe { SelectObject(self.mem_dc, bmp) };
        if old.is_null() {
            unsafe {
                let _ = DeleteObject(bmp);
            }
            return false;
        }

        self.bitmap = bmp;
        self.old_bitmap = old;
        self.bits = raw_bits.cast::<u32>();
        self.width = width;
        self.height = height;
        true
    }

    /// The buffer `HDC` for GDI text (`DrawTextW`) and `DrawIconEx`.
    #[inline]
    pub const fn hdc(&self) -> HDC {
        self.mem_dc
    }

    /// Direct CPU access to the pixels (after a `GdiFlush`).
    pub fn surface_mut(&mut self) -> Option<PixelSurface<'_>> {
        if !self.is_allocated() || self.width <= 0 || self.height <= 0 {
            return None;
        }
        let len = (self.width as usize).checked_mul(self.height as usize)?;
        unsafe {
            let _ = GdiFlush();
            let pixels = slice::from_raw_parts_mut(self.bits, len);
            Some(PixelSurface {
                pixels,
                width: self.width,
                height: self.height,
            })
        }
    }

    /// Copies the dirty `dirty` rectangle to the window `HDC` (`BitBlt`).
    pub fn present(&self, dst_dc: HDC, dirty: &RECT) {
        if !self.is_allocated() || dst_dc.is_null() {
            return;
        }
        let x0 = dirty.left.max(0);
        let y0 = dirty.top.max(0);
        let x1 = dirty.right.min(self.width);
        let y1 = dirty.bottom.min(self.height);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        unsafe {
            let _ = BitBlt(
                dst_dc,
                x0,
                y0,
                x1 - x0,
                y1 - y0,
                self.mem_dc,
                x0,
                y0,
                SRCCOPY,
            );
        }
    }

    /// Copies the whole frame to the window `HDC`.
    pub fn present_full(&self, dst_dc: HDC) {
        let full = RECT {
            left: 0,
            top: 0,
            right: self.width,
            bottom: self.height,
        };
        self.present(dst_dc, &full);
    }

    /// Frees the `HBITMAP` and `HDC` (call when the window hides to save RAM).
    pub fn release(&mut self) {
        self.release_bitmap();
        if !self.mem_dc.is_null() {
            unsafe {
                let _ = DeleteDC(self.mem_dc);
            }
            self.mem_dc = null_mut();
        }
    }

    fn release_bitmap(&mut self) {
        if !self.mem_dc.is_null() && !self.old_bitmap.is_null() {
            unsafe {
                let _ = SelectObject(self.mem_dc, self.old_bitmap);
            }
            self.old_bitmap = null_mut();
        }
        if !self.bitmap.is_null() {
            unsafe {
                let _ = DeleteObject(self.bitmap);
            }
            self.bitmap = null_mut();
        }
        self.bits = null_mut();
        self.width = 0;
        self.height = 0;
    }
}

impl Drop for DibSurface {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel_at(buf: &[u32], width: i32, x: i32, y: i32) -> u32 {
        let idx = (y as usize) * (width as usize) + (x as usize);
        buf.get(idx).copied().unwrap_or(0)
    }

    #[test]
    fn sdf_rounded_rect_corners_are_antialiased_and_center_is_exact_bgra() {
        let (w, h) = (32, 32);
        let mut buf = vec![0u32; (w * h) as usize];
        let fill = Rgba::new(0xE0, 0x30, 0x45, 0xFF);
        let rc = RECT {
            left: 4,
            top: 4,
            right: 28,
            bottom: 28,
        };

        {
            let mut surf = PixelSurface::from_slice(&mut buf, w, h).unwrap();
            surf.fill_rounded_rect(&rc, 6.0, fill);
        }

        // Corner pixel is cut away by the 6 px radius; outside stays untouched.
        assert_eq!(pixel_at(&buf, w, 4, 4), 0);
        assert_eq!(pixel_at(&buf, w, 0, 0), 0);
        // Centre and the straight top edge are exact BGRA.
        assert_eq!(pixel_at(&buf, w, 16, 16), fill.to_premul_bgra());
        assert_eq!(pixel_at(&buf, w, 16, 4), fill.to_premul_bgra());

        // The corner arc must contain at least one anti-aliased pixel (0 < a < 255).
        let mut has_aa = false;
        for y in 4..10 {
            for x in 4..10 {
                let alpha = (pixel_at(&buf, w, x, y) >> 24) & 0xFF;
                if alpha > 0 && alpha < 255 {
                    has_aa = true;
                }
            }
        }
        assert!(has_aa, "expected anti-aliased corner pixels on rounded arc");
    }

    #[test]
    fn stroke_rounded_rect_keeps_interior_transparent() {
        let (w, h) = (40, 40);
        let mut buf = vec![0u32; (w * h) as usize];
        let border = Rgba::new(0xFF, 0xFF, 0xFF, 0xFF);
        let rc = RECT {
            left: 2,
            top: 2,
            right: 38,
            bottom: 38,
        };

        {
            let mut surf = PixelSurface::from_slice(&mut buf, w, h).unwrap();
            surf.stroke_rounded_rect(&rc, 6.0, 2.0, border);
        }

        assert_eq!(pixel_at(&buf, w, 20, 20), 0);
        assert_eq!(pixel_at(&buf, w, 2, 2), 0);
        assert_eq!(pixel_at(&buf, w, 20, 2), border.to_premul_bgra());
        assert_eq!(pixel_at(&buf, w, 20, 3), border.to_premul_bgra());
        assert_eq!(pixel_at(&buf, w, 20, 4), 0);
    }

    #[test]
    fn fill_circle_renders_symmetric_knob() {
        let (w, h) = (24, 24);
        let mut buf = vec![0u32; (w * h) as usize];
        let white = Rgba::new(255, 255, 255, 255);

        {
            let mut surf = PixelSurface::from_slice(&mut buf, w, h).unwrap();
            surf.fill_circle(12.0, 12.0, 6.0, white);
        }

        assert_eq!(pixel_at(&buf, w, 12, 12), white.to_premul_bgra());
        assert_eq!(pixel_at(&buf, w, 2, 2), 0);
        assert_eq!(pixel_at(&buf, w, 7, 12), pixel_at(&buf, w, 16, 12));
    }

    #[test]
    fn premul_alpha_matches_reference_values() {
        let half = Rgba::new(200, 100, 50, 128);
        let packed = half.to_premul_bgra();
        let a = (packed >> 24) & 0xFF;
        let r = ((packed >> 16) & 0xFF) as i32;
        assert_eq!(a, 128);
        assert!(
            (r - 100).abs() <= 1,
            "premultiplied r should be ~200*128/255, got {r}"
        );
        assert_eq!(Rgba::new(1, 2, 3, 0).to_premul_bgra(), 0);
    }

    #[test]
    fn argb_and_colorref_conversions_round_trip() {
        let c = Rgba::from_argb(0x80E83454);
        assert_eq!((c.r, c.g, c.b, c.a), (0xE8, 0x34, 0x54, 0x80));
        let o = Rgba::from_colorref(0xFF0000, 255); // COLORREF blue
        assert_eq!((o.r, o.g, o.b, o.a), (0, 0, 0xFF, 255));
        assert_eq!(Rgba::opaque(0xFF0000).to_premul_bgra(), 0xFF0000FF);
    }

    #[test]
    fn dib_surface_allocates_reuses_and_releases() {
        let mut dib = DibSurface::new();
        assert!(!dib.is_allocated());

        assert!(dib.ensure_size(64, 32));
        assert!(dib.is_allocated());
        assert_eq!((dib.width(), dib.height()), (64, 32));

        let ptr_before = dib.bits;
        // Same size must not recreate the HBITMAP.
        assert!(dib.ensure_size(64, 32));
        assert_eq!(dib.bits, ptr_before);

        {
            let mut surf = dib.surface_mut().unwrap();
            surf.clear(Rgba::opaque(0x00112233));
        }

        assert!(dib.ensure_size(128, 64));
        assert_eq!((dib.width(), dib.height()), (128, 64));

        dib.release();
        assert!(!dib.is_allocated());
        assert_eq!((dib.width(), dib.height()), (0, 0));
    }
}
