//! Picture decoders for the viewer: [`VideoDecoder`] turns compressed record payloads into pictures.
//!
//! The codec is recognised from the payload ([`sniff`]): JPEG starts with `FF D8`, H.264 is Annex-B
//! (start codes `00 00 01` / `00 00 00 01`, low-latency, no B-frames, SPS/PPS with each IDR).
//! H.264 uses Media Foundation (DXVA through a D3D11 device manager, software inside the MFT when no
//! GPU is usable) on Windows and a VideoToolbox session on macOS.

use crate::Result;

/// One decoded picture, RGBA.
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

/// A decoded NV12 picture as the decoder left it: a luma plane of `rows` rows of `pitch` bytes, then the
/// interleaved half-height chroma plane. Left unconverted so the viewer can do that on the GPU.
pub struct Nv12 {
    pub width: usize,
    pub height: usize,
    pub pitch: usize,
    pub rows: usize,
    pub data: Vec<u8>,
}

impl Nv12 {
    /// CPU conversion (only for viewers without a usable shader path).
    pub fn to_rgba(&self) -> Vec<u8> {
        nv12_to_rgba(
            &self.data,
            self.pitch,
            &self.data[self.pitch * self.rows..],
            self.pitch,
            self.width,
            self.height,
        )
    }
}

/// What a decoder hands over: converted pixels or raw NV12.
pub enum Frame {
    Rgba(Picture),
    Nv12(Nv12),
}

/// Decodes consecutive payloads of one codec. H.264 keeps state between calls (references, parameter
/// sets), so its payloads must be fed in order and none may be skipped.
pub trait VideoDecoder: Send {
    fn name(&self) -> &'static str;
    /// Feeds one payload; returns the pictures that came out (usually 0 or 1).
    fn decode(&mut self, data: &[u8]) -> Result<Vec<Picture>>;
    /// Like [`VideoDecoder::decode`] but may leave the colour conversion to the caller.
    fn decode_frames(&mut self, data: &[u8]) -> Result<Vec<Frame>> {
        Ok(self.decode(data)?.into_iter().map(Frame::Rgba).collect())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    Jpeg,
    H264,
}

/// Which codec a frame payload holds.
pub fn sniff(data: &[u8]) -> Option<Codec> {
    if data.starts_with(&[0xFF, 0xD8]) {
        Some(Codec::Jpeg)
    } else if data.starts_with(&[0, 0, 1]) || data.starts_with(&[0, 0, 0, 1]) {
        Some(Codec::H264)
    } else {
        None
    }
}

/// JPEG pictures (each stands alone, so frames may be skipped).
pub struct JpegDecoder;

impl VideoDecoder for JpegDecoder {
    fn name(&self) -> &'static str {
        "JPEG"
    }
    fn decode(&mut self, data: &[u8]) -> Result<Vec<Picture>> {
        let (width, height, rgba) = crate::capture::decode_jpeg(data)?;
        Ok(vec![Picture {
            width,
            height,
            rgba,
        }])
    }
}

/// The best H.264 decoder this OS offers.
pub fn new_h264() -> Result<Box<dyn VideoDecoder>> {
    #[cfg(windows)]
    {
        Ok(Box::new(mf::MfH264::new()?))
    }
    #[cfg(target_os = "macos")]
    {
        Ok(Box::new(vt::VtH264::new()))
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        Err(Error::Protocol("no H.264 decoder on this OS".into()))
    }
}

/// Whether an H.264 decoder works on this machine (probed once, on a scratch thread).
pub fn h264_available() -> bool {
    static OK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OK.get_or_init(|| {
        std::thread::spawn(|| new_h264().is_ok())
            .join()
            .unwrap_or(false)
    })
}

/// A decoded H.264 picture ready for upload.
pub struct Decoded {
    pub pixels: Pixels,
    pub bytes: usize,
    pub capture_ms: u64,
    /// Milliseconds the decoder needed for this access unit.
    pub decode_ms: f32,
}

/// A picture ready for the screen.
pub enum Pixels {
    Image(eframe::egui::ColorImage),
    Nv12(Nv12),
}

struct Unit {
    data: Vec<u8>,
    keyframe: bool,
    capture_ms: u64,
}

/// H.264 decoding on its own thread: access units go in (never dropped except to jump to a newer keyframe when
/// the decoder fell behind), the newest decoded picture comes out. After a decode error the stream is skipped
/// until the next keyframe, which `want_key` asks the host for.
pub struct H264Pipeline {
    tx: std::sync::mpsc::SyncSender<Unit>,
    out: std::sync::Arc<std::sync::Mutex<Option<Decoded>>>,
}

impl H264Pipeline {
    /// `raw_nv12`: hand NV12 pictures to the UI unconverted (it draws them with a shader).
    pub fn new(
        wake: std::sync::Arc<dyn Fn() + Send + Sync>,
        want_key: std::sync::Arc<dyn Fn() + Send + Sync>,
        raw_nv12: bool,
    ) -> H264Pipeline {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Unit>(256);
        let out = std::sync::Arc::new(std::sync::Mutex::new(None::<Decoded>));
        let slot = out.clone();
        let _ = std::thread::Builder::new()
            .name("KeyMate H264 Decode".into())
            .spawn(move || {
                let mut dec: Option<Box<dyn VideoDecoder>> = None;
                let mut need_key = false;
                while let Ok(first) = rx.recv() {
                    let mut batch = vec![first];
                    while let Ok(u) = rx.try_recv() {
                        batch.push(u);
                    }
                    // behind: start at the newest keyframe in the backlog
                    if let Some(k) = batch.iter().rposition(|u| u.keyframe) {
                        batch.drain(..k);
                        need_key = false;
                    }
                    let mut newest = None;
                    let t_dec = std::time::Instant::now();
                    for u in batch {
                        if need_key && !u.keyframe {
                            continue;
                        }
                        if dec.is_none() {
                            dec = new_h264().ok();
                        }
                        let Some(d) = dec.as_mut() else { continue };
                        match d.decode_frames(&u.data) {
                            Ok(mut pics) => {
                                if let Some(p) = pics.pop() {
                                    newest = Some((u.data.len(), u.capture_ms, p));
                                }
                            }
                            Err(_) => {
                                dec = None;
                                need_key = true;
                                want_key();
                            }
                        }
                    }
                    if let Some((bytes, capture_ms, p)) = newest {
                        let pixels = match p {
                            Frame::Nv12(n) if raw_nv12 => Pixels::Nv12(n),
                            Frame::Nv12(n) => {
                                Pixels::Image(eframe::egui::ColorImage::from_rgba_premultiplied(
                                    [n.width, n.height],
                                    &n.to_rgba(),
                                ))
                            }
                            Frame::Rgba(p) => {
                                Pixels::Image(eframe::egui::ColorImage::from_rgba_premultiplied(
                                    [p.width, p.height],
                                    &p.rgba,
                                ))
                            }
                        };
                        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Decoded {
                            pixels,
                            bytes,
                            capture_ms,
                            decode_ms: t_dec.elapsed().as_secs_f32() * 1000.0,
                        });
                        wake();
                    }
                }
            });
        H264Pipeline { tx, out }
    }

    pub fn push(&self, data: Vec<u8>, keyframe: bool, capture_ms: u64) {
        let _ = self.tx.try_send(Unit {
            data,
            keyframe,
            capture_ms,
        });
    }

    /// The newest picture decoded since the last call.
    pub fn take(&self) -> Option<Decoded> {
        self.out.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
}

/// Splits Annex-B into NAL units (without start codes).
pub fn split_nals(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::new();
    for (k, &s) in starts.iter().enumerate() {
        let mut e = starts.get(k + 1).map_or(data.len(), |n| n - 3);
        while e > s && data[e - 1] == 0 {
            e -= 1; // zero of a 4-byte start code
        }
        if e > s {
            out.push(&data[s..e]);
        }
    }
    out
}

/// NV12 (full-size Y plane, interleaved half-size UV plane) to RGBA. BT.709 for HD heights, BT.601
/// below, limited range, nearest chroma. Split over the cores by row bands.
pub fn nv12_to_rgba(
    y: &[u8],
    y_pitch: usize,
    uv: &[u8],
    uv_pitch: usize,
    width: usize,
    height: usize,
) -> Vec<u8> {
    let mut out = vec![255u8; width * height * 4];
    let (rv, gu, gv, bu) = if height >= 720 {
        (459, 55, 136, 541)
    } else {
        (409, 100, 208, 516)
    };
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(8);
    let band = (height.div_ceil(threads).max(2)) & !1;
    std::thread::scope(|sc| {
        for (bi, chunk) in out.chunks_mut(band * width * 4).enumerate() {
            let y0 = bi * band;
            sc.spawn(move || {
                for (r, row) in chunk.chunks_exact_mut(width * 4).enumerate() {
                    let yy = y0 + r;
                    let yrow = &y[yy * y_pitch..yy * y_pitch + width];
                    let uvrow =
                        &uv[(yy / 2) * uv_pitch..(yy / 2) * uv_pitch + width.div_ceil(2) * 2];
                    for x in 0..width {
                        let c = (yrow[x] as i32 - 16).max(0) * 298;
                        let u = uvrow[(x / 2) * 2] as i32 - 128;
                        let v = uvrow[(x / 2) * 2 + 1] as i32 - 128;
                        let px = &mut row[x * 4..x * 4 + 4];
                        px[0] = ((c + rv * v + 128) >> 8).clamp(0, 255) as u8;
                        px[1] = ((c - gu * u - gv * v + 128) >> 8).clamp(0, 255) as u8;
                        px[2] = ((c + bu * u + 128) >> 8).clamp(0, 255) as u8;
                    }
                }
            });
        }
    });
    out
}

#[cfg(windows)]
mod mf {
    use super::{Frame, Nv12, Picture, VideoDecoder};
    use crate::{Error, Result};
    use windows::core::Interface;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
    };

    fn e(what: &str, err: windows::core::Error) -> Error {
        Error::Protocol(format!("H.264 decoder: {what}: {err}"))
    }

    /// Media Foundation H.264 decoder MFT in low-latency mode, on the GPU (DXVA2/D3D11) when a
    /// hardware device is available.
    pub struct MfH264 {
        mft: IMFTransform,
        ctx: Option<ID3D11DeviceContext>,
        device: Option<ID3D11Device>,
        staging: Option<(ID3D11Texture2D, u32, u32)>,
        provides_samples: bool,
        out_size: (usize, usize),
        /// Padded frame size and row pitch of the NV12 output (system-memory buffers without `IMF2DBuffer`).
        coded: (usize, usize, usize),
        out_cap: u32,
        time: i64,
        gpu: bool,
        _manager: Option<IMFDXGIDeviceManager>,
    }

    // SAFETY: the decoder is created and used on one thread; the COM objects are free-threaded (MTA)
    // and the D3D11 device is multithread-protected.
    unsafe impl Send for MfH264 {}

    impl MfH264 {
        pub fn new() -> Result<MfH264> {
            // SAFETY: COM/MF calls on the creating thread; every object is owned by the returned value.
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                MFStartup(MF_VERSION, MFSTARTUP_FULL).map_err(|x| e("MFStartup", x))?;
                let mft: IMFTransform =
                    CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER)
                        .map_err(|x| e("create", x))?;
                if let Ok(attrs) = mft.GetAttributes() {
                    let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
                }
                let (mut device, mut ctx, mut manager) = (None, None, None);
                // KEYMATE_REMOTE_SOFT_DECODE=1 forces the system-memory path (what a PC without a GPU decoder uses)
                let soft = std::env::var_os("KEYMATE_REMOTE_SOFT_DECODE").is_some();
                if let Some((d, c, m)) = Self::gpu_manager().filter(|_| !soft) {
                    if mft
                        .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, m.as_raw() as usize)
                        .is_ok()
                    {
                        device = Some(d);
                        ctx = Some(c);
                        manager = Some(m);
                    }
                }
                let input = MFCreateMediaType().map_err(|x| e("media type", x))?;
                input
                    .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                    .map_err(|x| e("type", x))?;
                input
                    .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
                    .map_err(|x| e("type", x))?;
                mft.SetInputType(0, &input, 0)
                    .map_err(|x| e("input type", x))?;
                let mut me = MfH264 {
                    mft,
                    ctx,
                    device,
                    staging: None,
                    provides_samples: false,
                    out_size: (0, 0),
                    coded: (0, 0, 0),
                    out_cap: 0,
                    time: 0,
                    gpu: manager.is_some(),
                    _manager: manager,
                };
                me.set_output_type()?;
                me.mft
                    .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                    .map_err(|x| e("begin", x))?;
                me.mft
                    .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                    .map_err(|x| e("start", x))?;
                Ok(me)
            }
        }

        unsafe fn gpu_manager() -> Option<(ID3D11Device, ID3D11DeviceContext, IMFDXGIDeviceManager)>
        {
            let mut device: Option<ID3D11Device> = None;
            let mut ctx: Option<ID3D11DeviceContext> = None;
            // SAFETY: out-pointers to locals.
            unsafe {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut ctx),
                )
                .ok()?;
                let (device, ctx) = (device?, ctx?);
                if let Ok(mt) = device.cast::<ID3D11Multithread>() {
                    let _ = mt.SetMultithreadProtected(true);
                }
                let mut token = 0u32;
                let mut manager: Option<IMFDXGIDeviceManager> = None;
                MFCreateDXGIDeviceManager(&mut token, &mut manager).ok()?;
                let manager = manager?;
                manager.ResetDevice(&device, token).ok()?;
                Some((device, ctx, manager))
            }
        }

        /// Selects NV12 output and reads the picture size and buffer needs.
        unsafe fn set_output_type(&mut self) -> Result<()> {
            // SAFETY: COM calls on owned objects.
            unsafe {
                let mut i = 0;
                loop {
                    let t = self
                        .mft
                        .GetOutputAvailableType(0, i)
                        .map_err(|x| e("no NV12 output", x))?;
                    if t.GetGUID(&MF_MT_SUBTYPE).ok() == Some(MFVideoFormat_NV12) {
                        self.mft
                            .SetOutputType(0, &t, 0)
                            .map_err(|x| e("output type", x))?;
                        let fs = t.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0);
                        self.out_size = ((fs >> 32) as usize, (fs & 0xFFFF_FFFF) as usize);
                        let stride = self
                            .mft
                            .GetOutputCurrentType(0)
                            .ok()
                            .and_then(|c| c.GetUINT32(&MF_MT_DEFAULT_STRIDE).ok())
                            .map(|v| (v as i32).unsigned_abs() as usize)
                            .filter(|v| *v >= self.out_size.0)
                            .unwrap_or(self.out_size.0);
                        self.coded = (self.out_size.0, self.out_size.1, stride);
                        // the MFT pads to macroblocks; the aperture is the real picture size
                        let mut area = [0u8; 16];
                        let cur = self.mft.GetOutputCurrentType(0).unwrap_or(t);
                        if cur
                            .GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut area, None)
                            .is_ok()
                        {
                            let cx = i32::from_le_bytes([area[8], area[9], area[10], area[11]]);
                            let cy = i32::from_le_bytes([area[12], area[13], area[14], area[15]]);
                            if cx > 0 && cy > 0 {
                                self.out_size = (cx as usize, cy as usize);
                            }
                        }
                        break;
                    }
                    i += 1;
                }
                let info = self
                    .mft
                    .GetOutputStreamInfo(0)
                    .map_err(|x| e("stream info", x))?;
                self.provides_samples =
                    info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;
                self.out_cap = info.cbSize;
                Ok(())
            }
        }

        unsafe fn read_sample(&mut self, sample: &IMFSample) -> Result<Nv12> {
            // SAFETY: buffers are locked/mapped for the duration of the copy only.
            unsafe {
                let buf = sample
                    .ConvertToContiguousBuffer()
                    .map_err(|x| e("buffer", x))?;
                let (w, h) = self.out_size;
                if let (Some(ctx), Some(device)) = (&self.ctx, &self.device) {
                    if let Ok(dxgi) = buf.cast::<IMFDXGIBuffer>() {
                        let mut raw = std::ptr::null_mut::<std::ffi::c_void>();
                        dxgi.GetResource(&ID3D11Texture2D::IID, &mut raw)
                            .map_err(|x| e("texture", x))?;
                        let tex = ID3D11Texture2D::from_raw(raw);
                        let sub = dxgi.GetSubresourceIndex().unwrap_or(0);
                        let mut desc = D3D11_TEXTURE2D_DESC::default();
                        tex.GetDesc(&mut desc);
                        if self
                            .staging
                            .as_ref()
                            .is_none_or(|(_, sw, sh)| *sw != desc.Width || *sh != desc.Height)
                        {
                            let mut d = desc;
                            d.Usage = D3D11_USAGE_STAGING;
                            d.BindFlags = 0;
                            d.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                            d.MiscFlags = 0;
                            d.ArraySize = 1;
                            d.MipLevels = 1;
                            let mut st = None;
                            device
                                .CreateTexture2D(&d, None, Some(&mut st))
                                .map_err(|x| e("staging", x))?;
                            self.staging = st.map(|s| (s, desc.Width, desc.Height));
                        }
                        let (st, _, _) = self.staging.as_ref().ok_or_else(|| {
                            Error::Protocol("H.264 decoder: no staging texture".into())
                        })?;
                        ctx.CopySubresourceRegion(st, 0, 0, 0, 0, &tex, sub, None);
                        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                        ctx.Map(st, 0, D3D11_MAP_READ, 0, Some(&mut m))
                            .map_err(|x| e("map", x))?;
                        let pitch = m.RowPitch as usize;
                        let rows = desc.Height as usize;
                        let all =
                            std::slice::from_raw_parts(m.pData as *const u8, pitch * rows * 3 / 2);
                        let pic = Nv12 {
                            width: w,
                            height: h,
                            pitch,
                            rows,
                            data: all.to_vec(),
                        };
                        ctx.Unmap(st, 0);
                        return Ok(pic);
                    }
                }
                // software MFT: system-memory NV12, pitch from the 2-D buffer
                let Ok(b2d) = buf.cast::<IMF2DBuffer>() else {
                    // plain memory buffer (the software decoder): rows are `coded.2` bytes apart, the chroma
                    // plane follows the luma plane
                    let (mut p, mut max, mut cur) = (std::ptr::null_mut::<u8>(), 0u32, 0u32);
                    buf.Lock(&mut p, Some(&mut max), Some(&mut cur))
                        .map_err(|x| e("lock", x))?;
                    let (_, ch, pitch) = self.coded;
                    let (pitch, rows) = if pitch > 0 && ch > 0 && pitch * ch * 3 / 2 <= cur as usize
                    {
                        (pitch, ch)
                    } else {
                        // unknown padding: derive the pitch from the data size
                        let pitch = w.max(1);
                        (pitch, (cur as usize * 2 / 3 / pitch).max(h))
                    };
                    let need = pitch * rows * 3 / 2;
                    let r = if need <= cur as usize {
                        let all = std::slice::from_raw_parts(p, need);
                        Ok(Nv12 {
                            width: w,
                            height: h,
                            pitch,
                            rows,
                            data: all.to_vec(),
                        })
                    } else {
                        Err(Error::Protocol("H.264 decoder: short output buffer".into()))
                    };
                    let _ = buf.Unlock();
                    return r;
                };
                let (mut p, mut pitch) = (std::ptr::null_mut::<u8>(), 0i32);
                b2d.Lock2D(&mut p, &mut pitch).map_err(|x| e("lock", x))?;
                let pitch = pitch.unsigned_abs() as usize;
                let len = buf.GetCurrentLength().unwrap_or(0) as usize;
                let rows = (len * 2 / 3 / pitch.max(1)).max(h);
                let all = std::slice::from_raw_parts(p, pitch * rows * 3 / 2);
                let pic = Nv12 {
                    width: w,
                    height: h,
                    pitch,
                    rows,
                    data: all.to_vec(),
                };
                let _ = b2d.Unlock2D();
                Ok(pic)
            }
        }
    }

    impl VideoDecoder for MfH264 {
        fn name(&self) -> &'static str {
            if self.gpu {
                "H.264 (DXVA)"
            } else {
                "H.264 (Media Foundation)"
            }
        }

        fn decode(&mut self, data: &[u8]) -> Result<Vec<Picture>> {
            Ok(self
                .decode_frames(data)?
                .into_iter()
                .map(|f| match f {
                    Frame::Nv12(n) => Picture {
                        width: n.width,
                        height: n.height,
                        rgba: n.to_rgba(),
                    },
                    Frame::Rgba(p) => p,
                })
                .collect())
        }

        fn decode_frames(&mut self, data: &[u8]) -> Result<Vec<Frame>> {
            // SAFETY: COM calls on owned objects; the sample owns its buffer.
            unsafe {
                let buf = MFCreateMemoryBuffer(data.len() as u32).map_err(|x| e("buffer", x))?;
                let mut p = std::ptr::null_mut::<u8>();
                buf.Lock(&mut p, None, None).map_err(|x| e("lock", x))?;
                std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
                buf.Unlock().map_err(|x| e("unlock", x))?;
                buf.SetCurrentLength(data.len() as u32)
                    .map_err(|x| e("length", x))?;
                let sample = MFCreateSample().map_err(|x| e("sample", x))?;
                sample.AddBuffer(&buf).map_err(|x| e("add", x))?;
                self.time += 333_333;
                let _ = sample.SetSampleTime(self.time);
                self.mft
                    .ProcessInput(0, &sample, 0)
                    .map_err(|x| e("input", x))?;
                let mut out = Vec::new();
                loop {
                    let mut own: Option<IMFSample> = None;
                    if !self.provides_samples {
                        let b = MFCreateMemoryBuffer(self.out_cap.max(1 << 20))
                            .map_err(|x| e("out buffer", x))?;
                        let s = MFCreateSample().map_err(|x| e("out sample", x))?;
                        s.AddBuffer(&b).map_err(|x| e("add", x))?;
                        own = Some(s);
                    }
                    let mut db = [MFT_OUTPUT_DATA_BUFFER {
                        dwStreamID: 0,
                        pSample: std::mem::ManuallyDrop::new(own),
                        dwStatus: 0,
                        pEvents: std::mem::ManuallyDrop::new(None),
                    }];
                    let mut status = 0u32;
                    let r = self.mft.ProcessOutput(0, &mut db, &mut status);
                    let got = std::mem::ManuallyDrop::take(&mut db[0].pSample);
                    let _ = std::mem::ManuallyDrop::take(&mut db[0].pEvents);
                    match r {
                        Ok(()) => {
                            if let Some(s) = got {
                                out.push(Frame::Nv12(self.read_sample(&s)?));
                            }
                        }
                        Err(err) if err.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
                        Err(err) if err.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                            self.set_output_type()?;
                        }
                        Err(err) => return Err(e("output", err)),
                    }
                }
                Ok(out)
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod vt {
    //! VideoToolbox `VTDecompressionSession` through raw framework bindings (compile-checked from
    //! Windows only). NV12 handling is shared with the Windows decoder.
    #![allow(non_snake_case, non_upper_case_globals, non_camel_case_types)]
    use super::{nv12_to_rgba, split_nals, Picture, VideoDecoder};
    use crate::{Error, Result};
    use std::ffi::c_void;
    use std::sync::Mutex;

    type OSStatus = i32;
    type CFTypeRef = *const c_void;
    type CMFormatDescriptionRef = CFTypeRef;
    type CMBlockBufferRef = CFTypeRef;
    type CMSampleBufferRef = CFTypeRef;
    type CVImageBufferRef = CFTypeRef;
    type VTDecompressionSessionRef = CFTypeRef;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CMTime {
        value: i64,
        timescale: i32,
        flags: u32,
        epoch: i64,
    }
    #[repr(C)]
    struct CMSampleTimingInfo {
        duration: CMTime,
        presentation: CMTime,
        decode: CMTime,
    }
    type OutputCallback = extern "C" fn(
        refcon: *mut c_void,
        frame_refcon: *mut c_void,
        status: OSStatus,
        flags: u32,
        image: CVImageBufferRef,
        pts: CMTime,
        duration: CMTime,
    );
    #[repr(C)]
    struct VTDecompressionOutputCallbackRecord {
        callback: OutputCallback,
        refcon: *mut c_void,
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(cf: CFTypeRef);
    }
    #[link(name = "CoreMedia", kind = "framework")]
    extern "C" {
        fn CMVideoFormatDescriptionCreateFromH264ParameterSets(
            alloc: CFTypeRef,
            count: usize,
            pointers: *const *const u8,
            sizes: *const usize,
            nal_header_length: i32,
            out: *mut CMFormatDescriptionRef,
        ) -> OSStatus;
        fn CMBlockBufferCreateWithMemoryBlock(
            alloc: CFTypeRef,
            memory: *mut c_void,
            length: usize,
            block_alloc: CFTypeRef,
            custom: *const c_void,
            offset: usize,
            data_length: usize,
            flags: u32,
            out: *mut CMBlockBufferRef,
        ) -> OSStatus;
        fn CMSampleBufferCreate(
            alloc: CFTypeRef,
            data: CMBlockBufferRef,
            ready: u8,
            make_ready: *const c_void,
            refcon: *const c_void,
            format: CMFormatDescriptionRef,
            num_samples: isize,
            num_timing: isize,
            timing: *const CMSampleTimingInfo,
            num_sizes: isize,
            sizes: *const usize,
            out: *mut CMSampleBufferRef,
        ) -> OSStatus;
    }
    #[link(name = "VideoToolbox", kind = "framework")]
    extern "C" {
        fn VTDecompressionSessionCreate(
            alloc: CFTypeRef,
            format: CMFormatDescriptionRef,
            decoder_spec: CFTypeRef,
            image_attrs: CFTypeRef,
            callback: *const VTDecompressionOutputCallbackRecord,
            out: *mut VTDecompressionSessionRef,
        ) -> OSStatus;
        fn VTDecompressionSessionDecodeFrame(
            session: VTDecompressionSessionRef,
            sample: CMSampleBufferRef,
            flags: u32,
            frame_refcon: *mut c_void,
            info_flags: *mut u32,
        ) -> OSStatus;
        fn VTDecompressionSessionWaitForAsynchronousFrames(
            session: VTDecompressionSessionRef,
        ) -> OSStatus;
        fn VTDecompressionSessionInvalidate(session: VTDecompressionSessionRef);
    }
    #[link(name = "CoreVideo", kind = "framework")]
    extern "C" {
        fn CVPixelBufferLockBaseAddress(buf: CVImageBufferRef, flags: u64) -> i32;
        fn CVPixelBufferUnlockBaseAddress(buf: CVImageBufferRef, flags: u64) -> i32;
        fn CVPixelBufferGetWidth(buf: CVImageBufferRef) -> usize;
        fn CVPixelBufferGetHeight(buf: CVImageBufferRef) -> usize;
        fn CVPixelBufferGetPixelFormatType(buf: CVImageBufferRef) -> u32;
        fn CVPixelBufferGetBaseAddressOfPlane(buf: CVImageBufferRef, plane: usize) -> *const u8;
        fn CVPixelBufferGetBytesPerRowOfPlane(buf: CVImageBufferRef, plane: usize) -> usize;
        fn CVPixelBufferGetHeightOfPlane(buf: CVImageBufferRef, plane: usize) -> usize;
    }

    /// Pictures produced by the session callback, collected after each `decode`.
    struct Sink(Mutex<Vec<Result<Picture>>>);

    extern "C" fn on_frame(
        refcon: *mut c_void,
        _frame: *mut c_void,
        status: OSStatus,
        _flags: u32,
        image: CVImageBufferRef,
        _pts: CMTime,
        _dur: CMTime,
    ) {
        // SAFETY: `refcon` is the `Sink` owned by the decoder, alive as long as the session.
        let sink = unsafe { &*(refcon as *const Sink) };
        let r = if status != 0 || image.is_null() {
            Err(Error::Protocol(format!(
                "VideoToolbox decode status {status}"
            )))
        } else {
            // SAFETY: the image buffer is valid for the duration of the callback.
            unsafe { read_image(image) }
        };
        sink.0.lock().unwrap_or_else(|p| p.into_inner()).push(r);
    }

    unsafe fn read_image(image: CVImageBufferRef) -> Result<Picture> {
        // SAFETY: lock/unlock pair around plane reads of a valid pixel buffer.
        unsafe {
            // '420v' / '420f' bi-planar NV12
            let fmt = CVPixelBufferGetPixelFormatType(image);
            if fmt != 0x3432_3076 && fmt != 0x3432_3066 {
                return Err(Error::Protocol(format!("unexpected pixel format {fmt:#x}")));
            }
            CVPixelBufferLockBaseAddress(image, 1);
            let (w, h) = (CVPixelBufferGetWidth(image), CVPixelBufferGetHeight(image));
            let yp = CVPixelBufferGetBytesPerRowOfPlane(image, 0);
            let uvp = CVPixelBufferGetBytesPerRowOfPlane(image, 1);
            let y = std::slice::from_raw_parts(
                CVPixelBufferGetBaseAddressOfPlane(image, 0),
                yp * CVPixelBufferGetHeightOfPlane(image, 0),
            );
            let uv = std::slice::from_raw_parts(
                CVPixelBufferGetBaseAddressOfPlane(image, 1),
                uvp * CVPixelBufferGetHeightOfPlane(image, 1),
            );
            let rgba = nv12_to_rgba(y, yp, uv, uvp, w, h);
            CVPixelBufferUnlockBaseAddress(image, 1);
            Ok(Picture {
                width: w,
                height: h,
                rgba,
            })
        }
    }

    pub struct VtH264 {
        session: VTDecompressionSessionRef,
        format: CMFormatDescriptionRef,
        params: (Vec<u8>, Vec<u8>),
        sink: Box<Sink>,
    }

    // SAFETY: used from one thread at a time.
    unsafe impl Send for VtH264 {}

    impl VtH264 {
        pub fn new() -> VtH264 {
            VtH264 {
                session: std::ptr::null(),
                format: std::ptr::null(),
                params: (Vec::new(), Vec::new()),
                sink: Box::new(Sink(Mutex::new(Vec::new()))),
            }
        }

        /// (Re)creates the session when the SPS/PPS changed.
        unsafe fn open(&mut self, sps: &[u8], pps: &[u8]) -> Result<()> {
            if !self.session.is_null() && self.params.0 == sps && self.params.1 == pps {
                return Ok(());
            }
            // SAFETY: Core Media/VideoToolbox calls with valid pointers; old objects are released first.
            unsafe {
                self.close();
                let ptrs = [sps.as_ptr(), pps.as_ptr()];
                let sizes = [sps.len(), pps.len()];
                let mut fmt: CMFormatDescriptionRef = std::ptr::null();
                let st = CMVideoFormatDescriptionCreateFromH264ParameterSets(
                    std::ptr::null(),
                    2,
                    ptrs.as_ptr(),
                    sizes.as_ptr(),
                    4,
                    &mut fmt,
                );
                if st != 0 {
                    return Err(Error::Protocol(format!("format description {st}")));
                }
                let cb = VTDecompressionOutputCallbackRecord {
                    callback: on_frame,
                    refcon: &*self.sink as *const Sink as *mut c_void,
                };
                let mut session: VTDecompressionSessionRef = std::ptr::null();
                let st = VTDecompressionSessionCreate(
                    std::ptr::null(),
                    fmt,
                    std::ptr::null(),
                    std::ptr::null(),
                    &cb,
                    &mut session,
                );
                if st != 0 {
                    CFRelease(fmt);
                    return Err(Error::Protocol(format!(
                        "VTDecompressionSessionCreate {st}"
                    )));
                }
                self.session = session;
                self.format = fmt;
                self.params = (sps.to_vec(), pps.to_vec());
            }
            Ok(())
        }

        unsafe fn close(&mut self) {
            if !self.session.is_null() {
                // SAFETY: both objects were created by `open` and are released once.
                unsafe {
                    VTDecompressionSessionInvalidate(self.session);
                    CFRelease(self.session);
                    CFRelease(self.format);
                }
                self.session = std::ptr::null();
                self.format = std::ptr::null();
            }
        }
    }

    impl Drop for VtH264 {
        fn drop(&mut self) {
            // SAFETY: see `close`.
            unsafe { self.close() }
        }
    }

    impl VideoDecoder for VtH264 {
        fn name(&self) -> &'static str {
            "H.264 (VideoToolbox)"
        }

        fn decode(&mut self, data: &[u8]) -> Result<Vec<Picture>> {
            let (mut sps, mut pps) = (None, None);
            let mut avcc = Vec::with_capacity(data.len());
            for nal in split_nals(data) {
                match nal[0] & 0x1F {
                    7 => sps = Some(nal),
                    8 => pps = Some(nal),
                    9 | 6 => {}
                    _ => {
                        avcc.extend_from_slice(&(nal.len() as u32).to_be_bytes());
                        avcc.extend_from_slice(nal);
                    }
                }
            }
            // SAFETY: Core Media/VideoToolbox calls; `avcc` outlives the decode, which is waited for.
            unsafe {
                if let (Some(s), Some(p)) = (sps, pps) {
                    self.open(s, p)?;
                }
                if self.session.is_null() || avcc.is_empty() {
                    return Ok(Vec::new());
                }
                let mut block: CMBlockBufferRef = std::ptr::null();
                // null block allocator (kCFAllocatorNull semantics): the memory stays ours
                let st = CMBlockBufferCreateWithMemoryBlock(
                    std::ptr::null(),
                    avcc.as_mut_ptr() as *mut c_void,
                    avcc.len(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    avcc.len(),
                    0,
                    &mut block,
                );
                if st != 0 {
                    return Err(Error::Protocol(format!("block buffer {st}")));
                }
                let size = avcc.len();
                let mut sample: CMSampleBufferRef = std::ptr::null();
                let st = CMSampleBufferCreate(
                    std::ptr::null(),
                    block,
                    1,
                    std::ptr::null(),
                    std::ptr::null(),
                    self.format,
                    1,
                    0,
                    std::ptr::null(),
                    1,
                    &size,
                    &mut sample,
                );
                if st != 0 {
                    CFRelease(block);
                    return Err(Error::Protocol(format!("sample buffer {st}")));
                }
                let mut info = 0u32;
                let st = VTDecompressionSessionDecodeFrame(
                    self.session,
                    sample,
                    0,
                    std::ptr::null_mut(),
                    &mut info,
                );
                VTDecompressionSessionWaitForAsynchronousFrames(self.session);
                CFRelease(sample);
                CFRelease(block);
                if st != 0 {
                    return Err(Error::Protocol(format!("VT decode {st}")));
                }
            }
            let mut out = Vec::new();
            for r in self
                .sink
                .0
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .drain(..)
            {
                out.push(r?);
            }
            Ok(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_codecs() {
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF]), Some(Codec::Jpeg));
        assert_eq!(sniff(&[0, 0, 0, 1, 0x67]), Some(Codec::H264));
        assert_eq!(sniff(&[0, 0, 1, 0x67]), Some(Codec::H264));
        assert_eq!(sniff(b"hello"), None);
    }

    #[test]
    fn splits_annexb() {
        let d = [
            0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 4,
        ];
        let n = split_nals(&d);
        assert_eq!(n, vec![&[0x67u8, 1, 2][..], &[0x68, 3][..], &[0x65, 4][..]]);
    }

    #[test]
    fn nv12_grey_is_grey() {
        let (w, h) = (4, 4);
        let y = vec![126u8; w * h];
        let uv = vec![128u8; w * h / 2];
        let rgba = nv12_to_rgba(&y, w, &uv, w, w, h);
        assert!(rgba
            .chunks(4)
            .all(|p| p[0].abs_diff(128) <= 2 && p[0] == p[1] && p[1] == p[2] && p[3] == 255));
    }

    /// Groups the NALs of an Annex-B stream into access units (a new one starts at SPS, AUD or at a
    /// slice after a slice).
    pub fn access_units(stream: &[u8]) -> Vec<Vec<u8>> {
        let mut aus: Vec<Vec<u8>> = Vec::new();
        let mut has_slice = false;
        for nal in split_nals(stream) {
            let t = nal[0] & 0x1F;
            let starts = matches!(t, 7 | 9) || (matches!(t, 1 | 5) && has_slice);
            if starts && !aus.is_empty() && has_slice {
                has_slice = false;
                aus.push(Vec::new());
            }
            if aus.is_empty() {
                aus.push(Vec::new());
            }
            if matches!(t, 1 | 5) {
                has_slice = true;
            }
            let au = aus.last_mut().unwrap();
            au.extend_from_slice(&[0, 0, 0, 1]);
            au.extend_from_slice(nal);
        }
        aus
    }

    #[cfg(windows)]
    #[test]
    fn decodes_h264_fixture_with_media_foundation() {
        let stream = include_bytes!("../tests/fixtures/test.h264");
        let mut dec = new_h264().expect("decoder");
        let mut pictures = Vec::new();
        for au in access_units(stream) {
            pictures.extend(dec.decode(&au).expect("decode"));
        }
        eprintln!("decoder: {} pictures: {}", dec.name(), pictures.len());
        assert!(pictures.len() >= 15, "got {}", pictures.len());
        let p = &pictures[pictures.len() - 1];
        assert_eq!((p.width, p.height), (640, 360));
        let first = &p.rgba[..3];
        assert!(p.rgba.chunks(4).any(|px| &px[..3] != first));
    }

    #[cfg(windows)]
    #[test]
    fn pipeline_decodes_in_order_and_hands_over_the_newest() {
        let stream = include_bytes!("../tests/fixtures/test.h264");
        let (woke, key) = (
            std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0)),
            std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0)),
        );
        let (w, k) = (woke.clone(), key.clone());
        let p = H264Pipeline::new(
            std::sync::Arc::new(move || {
                w.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }),
            std::sync::Arc::new(move || {
                k.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }),
            false,
        );
        for (n, au) in access_units(stream).into_iter().enumerate() {
            p.push(au, n % 10 == 0, n as u64);
        }
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut last = None;
        while std::time::Instant::now() < until {
            if let Some(d) = p.take() {
                last = Some(d);
                if last.as_ref().is_some_and(|d| d.capture_ms >= 19) {
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let d = last.expect("a picture");
        let Pixels::Image(img) = &d.pixels else {
            panic!("converted picture expected")
        };
        assert_eq!(img.size, [640, 360]);
        assert_eq!(key.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(woke.load(std::sync::atomic::Ordering::SeqCst) >= 1);
    }
}
