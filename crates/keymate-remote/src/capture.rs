//! Desktop capture for the remote stream: GDI `StretchBlt` (HALFTONE, `CAPTUREBLT` so KeyMate's layered
//! cursor overlays are included) into a top-down 32-bit DIB, then JPEG encoding.
//!
//! GDI is used rather than DXGI Desktop Duplication: it works in every session type (RDP, basic display
//! adapter, multiple GPUs) without per-output handling, and at the stream's reduced resolution a full
//! capture costs a few milliseconds. Unchanged frames are detected with a cheap hash and not resent.
//!
//! On macOS every active display is captured with CoreGraphics (`CGDisplayCreateImage`) and drawn, scaled,
//! into one BGRA bitmap laid out like the global display space. Coordinates there are *points* (what
//! `CGEventPost` expects), not Retina pixels. macOS only shows other apps' windows once the person has
//! allowed KeyMate under System Settings → Privacy & Security → Screen Recording ([`screen_capture_allowed`]).

use crate::{Error, Result};

/// A screen rectangle in physical virtual-screen pixels (Windows) or global display points (macOS).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScreenRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl ScreenRect {
    /// Maps a normalised point (0..=1) of the streamed image to a screen pixel.
    pub fn denormalize(&self, nx: f32, ny: f32) -> (i32, i32) {
        let nx = if nx.is_finite() {
            nx.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let ny = if ny.is_finite() {
            ny.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let x = self.x + ((self.width - 1).max(0) as f32 * nx).round() as i32;
        let y = self.y + ((self.height - 1).max(0) as f32 * ny).round() as i32;
        (x, y)
    }
}

/// Output size keeping the aspect ratio, at most `max_width` wide (even sizes, minimum 2).
pub fn scaled_size(src_w: i32, src_h: i32, max_width: i32) -> (i32, i32) {
    let src_w = src_w.max(2);
    let src_h = src_h.max(2);
    let max_width = max_width.clamp(160, 7680);
    if src_w <= max_width {
        return (src_w & !1, src_h & !1);
    }
    let h = (src_h as i64 * max_width as i64 / src_w as i64) as i32;
    (max_width & !1, h.max(2) & !1)
}

/// The whole virtual screen (all monitors).
pub fn virtual_screen() -> ScreenRect {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
            SM_YVIRTUALSCREEN,
        };
        // SAFETY: plain metric queries.
        unsafe {
            ScreenRect {
                x: GetSystemMetrics(SM_XVIRTUALSCREEN),
                y: GetSystemMetrics(SM_YVIRTUALSCREEN),
                width: GetSystemMetrics(SM_CXVIRTUALSCREEN),
                height: GetSystemMetrics(SM_CYVIRTUALSCREEN),
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        mac::virtual_screen()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        ScreenRect::default()
    }
}

/// Whether the OS lets KeyMate see other apps' windows. Always true on Windows; on macOS this is the
/// Screen Recording permission (without it the stream shows only the wallpaper and menu bar).
pub fn screen_capture_allowed() -> bool {
    #[cfg(target_os = "macos")]
    {
        mac::preflight()
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

/// Asks for the Screen Recording permission (macOS shows its prompt once, then only System Settings can
/// change it). Returns whether it is granted now. No-op elsewhere.
pub fn request_screen_capture() -> bool {
    #[cfg(target_os = "macos")]
    {
        mac::request()
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

/// A captured frame: top-down BGRA pixels.
pub struct Frame {
    pub width: i32,
    pub height: i32,
    pub bgra: Vec<u8>,
    /// Screen area the frame shows.
    pub source: ScreenRect,
}

impl Frame {
    /// FNV-1a over a sparse sample of the pixels, used to skip unchanged frames.
    pub fn fingerprint(&self) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        // every 7th 32-bit pixel catches cursor moves and typing at stream resolution
        for px in self.bgra.chunks_exact(4).step_by(7) {
            let v = u32::from_le_bytes([px[0], px[1], px[2], px[3]]);
            h ^= v as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h ^ ((self.width as u64) << 32 | self.height as u64)
    }

    /// Encodes as baseline JPEG.
    pub fn to_jpeg(&self, quality: u8) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(self.bgra.len() / 10);
        let enc = jpeg_encoder::Encoder::new(&mut out, quality.clamp(10, 95));
        enc.encode(
            &self.bgra,
            self.width as u16,
            self.height as u16,
            jpeg_encoder::ColorType::Bgra,
        )
        .map_err(|e| Error::Protocol(format!("jpeg: {e}")))?;
        Ok(out)
    }
}

/// Decodes a JPEG to RGBA (used by the viewer). Returns (width, height, pixels).
pub fn decode_jpeg(jpeg: &[u8]) -> Result<(usize, usize, Vec<u8>)> {
    use zune_core::bytestream::ZCursor;
    use zune_core::colorspace::ColorSpace;
    use zune_core::options::DecoderOptions;
    let opts = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut d = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(jpeg), opts);
    let px = d
        .decode()
        .map_err(|e| Error::Protocol(format!("jpeg decode: {e:?}")))?;
    let info = d
        .info()
        .ok_or_else(|| Error::Protocol("jpeg without header".into()))?;
    let (w, h) = (info.width as usize, info.height as usize);
    if px.len() != w * h * 4 {
        return Err(Error::Protocol("unexpected jpeg output size".into()));
    }
    Ok((w, h, px))
}

/// Reusable GDI capturer (keeps the DIB between frames).
pub struct Capturer {
    #[cfg(windows)]
    gdi: Option<gdi::Surface>,
    #[cfg(target_os = "macos")]
    cg: Option<mac::Surface>,
}

impl Default for Capturer {
    fn default() -> Self {
        Self::new()
    }
}

impl Capturer {
    pub fn new() -> Self {
        Capturer {
            #[cfg(windows)]
            gdi: None,
            #[cfg(target_os = "macos")]
            cg: None,
        }
    }

    /// Captures `source`, scaled to at most `max_width` pixels wide.
    pub fn capture(&mut self, source: ScreenRect, max_width: i32) -> Result<Frame> {
        if source.width <= 0 || source.height <= 0 {
            return Err(Error::Win32("empty screen"));
        }
        let (w, h) = scaled_size(source.width, source.height, max_width);
        #[cfg(windows)]
        {
            if self
                .gdi
                .as_ref()
                .is_none_or(|s| s.width != w || s.height != h)
            {
                self.gdi = None;
                self.gdi = Some(gdi::Surface::new(w, h)?);
            }
            let s = self.gdi.as_mut().ok_or(Error::Win32("CreateDIBSection"))?;
            let bgra = s.grab(source)?;
            Ok(Frame {
                width: w,
                height: h,
                bgra,
                source,
            })
        }
        #[cfg(target_os = "macos")]
        {
            if self
                .cg
                .as_ref()
                .is_none_or(|s| s.width != w || s.height != h)
            {
                self.cg = None;
                self.cg = Some(mac::Surface::new(w, h)?);
            }
            let s = self
                .cg
                .as_mut()
                .ok_or(Error::Win32("CGBitmapContextCreate"))?;
            let bgra = s.grab(source)?;
            Ok(Frame {
                width: w,
                height: h,
                bgra,
                source,
            })
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let _ = (w, h);
            Err(Error::Win32("screen capture is not available on this OS"))
        }
    }
}

#[cfg(windows)]
mod gdi {
    use super::ScreenRect;
    use crate::{Error, Result};
    use std::ptr::null_mut;
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetDC, ReleaseDC,
        SelectObject, SetBrushOrgEx, SetStretchBltMode, StretchBlt, BITMAPINFO, BITMAPINFOHEADER,
        BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, HALFTONE, HBITMAP, HDC, HGDIOBJ, SRCCOPY,
    };

    pub struct Surface {
        pub width: i32,
        pub height: i32,
        dc: HDC,
        bmp: HBITMAP,
        old: HGDIOBJ,
        bits: *mut u8,
    }

    // SAFETY: the surface is used by one capture thread at a time (owned by `Capturer`).
    unsafe impl Send for Surface {}

    impl Surface {
        pub fn new(width: i32, height: i32) -> Result<Surface> {
            // SAFETY: standard memory DC + DIB section creation; every handle is released in Drop or on
            // the error paths below.
            unsafe {
                let screen = GetDC(null_mut());
                let dc = CreateCompatibleDC(screen);
                ReleaseDC(null_mut(), screen);
                if dc.is_null() {
                    return Err(Error::Win32("CreateCompatibleDC"));
                }
                let mut bi: BITMAPINFO = std::mem::zeroed();
                bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
                bi.bmiHeader.biWidth = width;
                bi.bmiHeader.biHeight = -height; // top-down
                bi.bmiHeader.biPlanes = 1;
                bi.bmiHeader.biBitCount = 32;
                bi.bmiHeader.biCompression = BI_RGB;
                let mut bits: *mut core::ffi::c_void = null_mut();
                let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
                if bmp.is_null() || bits.is_null() {
                    DeleteDC(dc);
                    return Err(Error::Win32("CreateDIBSection"));
                }
                let old = SelectObject(dc, bmp);
                SetStretchBltMode(dc, HALFTONE);
                SetBrushOrgEx(dc, 0, 0, null_mut());
                Ok(Surface {
                    width,
                    height,
                    dc,
                    bmp,
                    old,
                    bits: bits as *mut u8,
                })
            }
        }

        pub fn grab(&mut self, src: ScreenRect) -> Result<Vec<u8>> {
            // SAFETY: blits from the screen DC into our own DIB, then copies `width*height*4` bytes that
            // the DIB section owns.
            unsafe {
                let screen = GetDC(null_mut());
                if screen.is_null() {
                    return Err(Error::Win32("GetDC"));
                }
                let ok = StretchBlt(
                    self.dc,
                    0,
                    0,
                    self.width,
                    self.height,
                    screen,
                    src.x,
                    src.y,
                    src.width,
                    src.height,
                    SRCCOPY | CAPTUREBLT,
                );
                ReleaseDC(null_mut(), screen);
                if ok == 0 {
                    return Err(Error::Win32("StretchBlt"));
                }
                GdiFlush();
                let len = self.width as usize * self.height as usize * 4;
                let mut v = std::slice::from_raw_parts(self.bits, len).to_vec();
                // GDI leaves alpha undefined; make it opaque.
                for a in v.iter_mut().skip(3).step_by(4) {
                    *a = 255;
                }
                Ok(v)
            }
        }
    }

    impl Drop for Surface {
        fn drop(&mut self) {
            // SAFETY: handles created in `new`, released once.
            unsafe {
                SelectObject(self.dc, self.old);
                DeleteObject(self.bmp);
                DeleteDC(self.dc);
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod mac {
    //! CoreGraphics capture. Hand-written bindings: a handful of C functions from the system frameworks.

    use super::ScreenRect;
    use crate::{Error, Result};
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct CGPoint {
        x: f64,
        y: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct CGSize {
        width: f64,
        height: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct CGRect {
        origin: CGPoint,
        size: CGSize,
    }

    type Ref = *mut c_void;
    const ALPHA_PREMULTIPLIED_FIRST: u32 = 2;
    const BYTE_ORDER_32_LITTLE: u32 = 2 << 12;
    const INTERPOLATION_MEDIUM: i32 = 4;
    const MAX_DISPLAYS: usize = 16;

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGGetActiveDisplayList(max: u32, displays: *mut u32, count: *mut u32) -> i32;
        fn CGDisplayBounds(display: u32) -> CGRect;
        fn CGDisplayCreateImage(display: u32) -> Ref;
        fn CGImageRelease(image: Ref);
        fn CGColorSpaceCreateDeviceRGB() -> Ref;
        fn CGColorSpaceRelease(space: Ref);
        fn CGBitmapContextCreate(
            data: *mut c_void,
            width: usize,
            height: usize,
            bits_per_component: usize,
            bytes_per_row: usize,
            space: Ref,
            bitmap_info: u32,
        ) -> Ref;
        fn CGContextRelease(ctx: Ref);
        fn CGContextDrawImage(ctx: Ref, rect: CGRect, image: Ref);
        fn CGContextClearRect(ctx: Ref, rect: CGRect);
        fn CGContextSetInterpolationQuality(ctx: Ref, quality: i32);
        fn CGPreflightScreenCaptureAccess() -> bool;
        fn CGRequestScreenCaptureAccess() -> bool;
    }

    pub fn preflight() -> bool {
        // SAFETY: no arguments; available since macOS 10.15 (the minimum KeyMate supports).
        unsafe { CGPreflightScreenCaptureAccess() }
    }

    pub fn request() -> bool {
        // SAFETY: as above.
        unsafe { CGRequestScreenCaptureAccess() }
    }

    fn displays() -> Vec<(u32, CGRect)> {
        let mut ids = [0u32; MAX_DISPLAYS];
        let mut n = 0u32;
        // SAFETY: `ids` holds MAX_DISPLAYS entries and `n` receives how many were written.
        let err = unsafe { CGGetActiveDisplayList(MAX_DISPLAYS as u32, ids.as_mut_ptr(), &mut n) };
        if err != 0 {
            return Vec::new();
        }
        ids[..(n as usize).min(MAX_DISPLAYS)]
            .iter()
            // SAFETY: plain query on an id the system just returned.
            .map(|&d| (d, unsafe { CGDisplayBounds(d) }))
            .collect()
    }

    /// Union of all active displays, in global display points (origin: top-left of the main display).
    pub fn virtual_screen() -> ScreenRect {
        let ds = displays();
        if ds.is_empty() {
            return ScreenRect::default();
        }
        let (mut l, mut t, mut r, mut b) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for (_, rc) in &ds {
            l = l.min(rc.origin.x);
            t = t.min(rc.origin.y);
            r = r.max(rc.origin.x + rc.size.width);
            b = b.max(rc.origin.y + rc.size.height);
        }
        ScreenRect {
            x: l.floor() as i32,
            y: t.floor() as i32,
            width: (r - l).ceil() as i32,
            height: (b - t).ceil() as i32,
        }
    }

    /// A BGRA bitmap context reused between frames.
    pub struct Surface {
        pub width: i32,
        pub height: i32,
        ctx: Ref,
        pixels: Vec<u8>,
    }

    // SAFETY: the context is only used by the thread that owns the Surface.
    unsafe impl Send for Surface {}

    impl Surface {
        pub fn new(width: i32, height: i32) -> Result<Surface> {
            let (w, h) = (width.max(2) as usize, height.max(2) as usize);
            let mut pixels = vec![0u8; w * h * 4];
            // SAFETY: `pixels` outlives the context (both are owned by the Surface, the context is
            // released first in Drop) and is exactly w*h*4 bytes with a w*4 stride.
            let ctx = unsafe {
                let space = CGColorSpaceCreateDeviceRGB();
                let ctx = CGBitmapContextCreate(
                    pixels.as_mut_ptr().cast(),
                    w,
                    h,
                    8,
                    w * 4,
                    space,
                    ALPHA_PREMULTIPLIED_FIRST | BYTE_ORDER_32_LITTLE,
                );
                CGColorSpaceRelease(space);
                ctx
            };
            if ctx.is_null() {
                return Err(Error::Win32("CGBitmapContextCreate"));
            }
            // SAFETY: valid context.
            unsafe { CGContextSetInterpolationQuality(ctx, INTERPOLATION_MEDIUM) };
            Ok(Surface {
                width,
                height,
                ctx,
                pixels,
            })
        }

        /// Draws every display that intersects `src`, scaled to the surface, and returns the pixels
        /// (top-down BGRA, like the Windows path).
        pub fn grab(&mut self, src: ScreenRect) -> Result<Vec<u8>> {
            let (w, h) = (self.width as f64, self.height as f64);
            let sx = w / src.width.max(1) as f64;
            let sy = h / src.height.max(1) as f64;
            let full = CGRect {
                origin: CGPoint::default(),
                size: CGSize {
                    width: w,
                    height: h,
                },
            };
            let mut drawn = 0;
            // SAFETY: valid context; each image is released after drawing.
            unsafe {
                CGContextClearRect(self.ctx, full);
                for (id, b) in displays() {
                    let img = CGDisplayCreateImage(id);
                    if img.is_null() {
                        continue;
                    }
                    // CoreGraphics contexts have their origin at the bottom-left; the bitmap's first
                    // row is the top of the picture.
                    let x = (b.origin.x - src.x as f64) * sx;
                    let top = (b.origin.y - src.y as f64) * sy;
                    let dh = b.size.height * sy;
                    let rect = CGRect {
                        origin: CGPoint { x, y: h - top - dh },
                        size: CGSize {
                            width: b.size.width * sx,
                            height: dh,
                        },
                    };
                    CGContextDrawImage(self.ctx, rect, img);
                    CGImageRelease(img);
                    drawn += 1;
                }
            }
            if drawn == 0 {
                return Err(Error::Win32("CGDisplayCreateImage"));
            }
            Ok(self.pixels.clone())
        }
    }

    impl Drop for Surface {
        fn drop(&mut self) {
            // SAFETY: created in `new`, released once.
            unsafe { CGContextRelease(self.ctx) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaling_keeps_aspect() {
        assert_eq!(scaled_size(3840, 2160, 1600), (1600, 900));
        assert_eq!(scaled_size(1280, 720, 1600), (1280, 720));
        assert_eq!(scaled_size(1001, 501, 4000), (1000, 500));
    }

    #[test]
    fn denormalize_clamps() {
        let r = ScreenRect {
            x: -1920,
            y: 0,
            width: 3840,
            height: 1080,
        };
        assert_eq!(r.denormalize(0.0, 0.0), (-1920, 0));
        assert_eq!(r.denormalize(1.0, 1.0), (1919, 1079));
        assert_eq!(r.denormalize(5.0, f32::NAN), (1919, 0));
    }

    #[test]
    fn jpeg_round_trip() {
        let (w, h) = (64, 32);
        let mut bgra = vec![0u8; w * h * 4];
        for (i, px) in bgra.chunks_exact_mut(4).enumerate() {
            px.copy_from_slice(&[(i % 255) as u8, 80, 200, 255]);
        }
        let f = Frame {
            width: w as i32,
            height: h as i32,
            bgra,
            source: ScreenRect::default(),
        };
        let j = f.to_jpeg(80).unwrap();
        let (dw, dh, rgba) = decode_jpeg(&j).unwrap();
        assert_eq!((dw, dh), (w, h));
        // red channel of the decoded image ≈ blue... check the constant channels survived
        assert!((rgba[0] as i32 - 200).abs() < 12 && (rgba[1] as i32 - 80).abs() < 12);
        assert!(decode_jpeg(b"not a jpeg").is_err());
    }

    #[cfg(windows)]
    #[test]
    fn captures_the_desktop() {
        let mut c = Capturer::new();
        let src = virtual_screen();
        let f = c.capture(src, 640).unwrap();
        assert_eq!(f.width, 640);
        assert_eq!(f.bgra.len(), (f.width * f.height * 4) as usize);
        assert!(!f.to_jpeg(60).unwrap().is_empty());
    }
}
