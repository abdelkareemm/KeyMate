//! Screen capture for remote people and agent screenshots (needs Screen Recording permission; without it macOS
//! returns only the desktop wallpaper and menu bar, which [`capture_display`] reports as `permission_ok = false`).

use super::ffi::{self, Cf};

/// Captures a global-point rectangle, resampling Retina displays to the portable
/// one-pixel-per-coordinate contract. Gaps between displays are opaque black.
pub fn screen_bgra(rect: keymate_platform::geom::RectI) -> super::Result<Vec<u8>> {
    if !super::permissions::screen_recording() {
        return Err(super::Error::Permission("Screen Recording"));
    }
    let w = rect.width();
    let h = rect.height();
    if w <= 0 || h <= 0 || w > 16384 || h > 16384 {
        return Err(super::Error::Unsupported("invalid capture rectangle"));
    }
    let mut pixels = vec![0u8; w as usize * h as usize * 4];
    for p in pixels.chunks_exact_mut(4) {
        p[3] = 255;
    }
    for display in super::desktop::display_ids() {
        let Some(frame) = capture_display(Some(display)) else {
            continue;
        };
        let b = frame.bounds;
        let bw = b.width();
        let bh = b.height();
        if bw <= 0 || bh <= 0 {
            continue;
        }
        for y in rect.top.max(b.top)..rect.bottom.min(b.bottom) {
            for x in rect.left.max(b.left)..rect.right.min(b.right) {
                let sx = ((x - b.left) as u64 * frame.width as u64 / bw as u64) as usize;
                let sy = ((y - b.top) as u64 * frame.height as u64 / bh as u64) as usize;
                let src = sy * frame.stride as usize + sx * 4;
                let dst = ((y - rect.top) as usize * w as usize + (x - rect.left) as usize) * 4;
                pixels[dst..dst + 4].copy_from_slice(&frame.pixels[src..src + 4]);
            }
        }
    }
    Ok(pixels)
}

/// One captured frame, BGRA top-down (premultiplied, alpha 255 for screen content).
pub struct Frame {
    pub width: u32,
    pub height: u32,
    /// Bytes per row of `pixels` (always `width * 4`).
    pub stride: u32,
    pub pixels: Vec<u8>,
    /// Display bounds in global points; `width/height` are pixels (Retina = 2x).
    pub bounds: keymate_platform::geom::RectI,
    pub permission_ok: bool,
}

/// Captures one display (`None` = main display).
pub fn capture_display(display: Option<u32>) -> Option<Frame> {
    // SAFETY: plain call.
    let id = display.unwrap_or_else(|| unsafe { ffi::CGMainDisplayID() });
    // SAFETY: returns an owned CGImage or null.
    let img = unsafe { ffi::CGDisplayCreateImage(id) };
    if img.is_null() {
        return None;
    }
    struct Img(ffi::CGImageRef);
    impl Drop for Img {
        fn drop(&mut self) {
            // SAFETY: we own the image.
            unsafe { ffi::CGImageRelease(self.0) };
        }
    }
    let img = Img(img);
    // SAFETY: img valid for all queries below; the copied data is owned by `data`.
    unsafe {
        let w = ffi::CGImageGetWidth(img.0);
        let h = ffi::CGImageGetHeight(img.0);
        let bpr = ffi::CGImageGetBytesPerRow(img.0);
        let bpp = ffi::CGImageGetBitsPerPixel(img.0);
        if bpp != 32 || w == 0 || h == 0 {
            return None;
        }
        let data = Cf::new(ffi::CGDataProviderCopyData(ffi::CGImageGetDataProvider(
            img.0,
        )))?;
        let ptr = ffi::CFDataGetBytePtr(data.ptr());
        let len = ffi::CFDataGetLength(data.ptr()) as usize;
        if ptr.is_null() || len < bpr * (h - 1) + w * 4 {
            return None;
        }
        let src = std::slice::from_raw_parts(ptr, len);
        let mut pixels = Vec::with_capacity(w * h * 4);
        for row in 0..h {
            pixels.extend_from_slice(&src[row * bpr..row * bpr + w * 4]);
        }
        // Display captures are 32-bit BGRA little-endian (kCGImageAlphaNoneSkipFirst | ByteOrder32Little);
        // other byte orders (rare, external HDR displays) are swizzled from RGBA.
        let info = ffi::CGImageGetBitmapInfo(img.0);
        if info & (7 << 12) != ffi::kCGBitmapByteOrder32Little {
            for px in pixels.chunks_exact_mut(4) {
                px.swap(0, 2);
            }
        }
        for px in pixels.chunks_exact_mut(4) {
            px[3] = 255;
        }
        Some(Frame {
            width: w as u32,
            height: h as u32,
            stride: (w * 4) as u32,
            pixels,
            bounds: super::desktop::display_bounds(id),
            permission_ok: super::permissions::screen_recording(),
        })
    }
}
