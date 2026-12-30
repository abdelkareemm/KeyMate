//! Windows pipeline: DXGI Desktop Duplication, D3D11 video processor (BGRA to NV12 plus scaling, all on
//! the GPU) and a Media Foundation H.264 encoder (hardware MFT through D3D11 surfaces, or the software
//! MFT through system memory).

use std::mem::ManuallyDrop;
use std::time::{Duration, Instant};

use windows::core::{Interface, GUID};
use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::Variant::{VARIANT, VT_BOOL, VT_UI4};

use super::{annexb, fit_size, Backend, Control, EncodedFrame};
use crate::capture::ScreenRect;
use crate::{Error, Result};

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> Error {
    move |e| Error::Protocol(format!("{what}: {e}"))
}

fn var_u32(v: u32) -> VARIANT {
    // SAFETY: an all-zero VARIANT is VT_EMPTY; the fields set below are the VT_UI4 payload.
    unsafe {
        let mut x: VARIANT = std::mem::zeroed();
        let inner = &mut *x.Anonymous.Anonymous;
        inner.vt = VT_UI4;
        inner.Anonymous.ulVal = v;
        x
    }
}

fn var_bool(v: bool) -> VARIANT {
    // SAFETY: as above, VT_BOOL payload.
    unsafe {
        let mut x: VARIANT = std::mem::zeroed();
        let inner = &mut *x.Anonymous.Anonymous;
        inner.vt = VT_BOOL;
        inner.Anonymous.boolVal = v.into();
        x
    }
}

fn pack(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | lo as u64
}

pub(crate) struct WinBackend {
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    dup: IDXGIOutputDuplication,
    source: ScreenRect,
    native: (u32, u32),
    /// Private copy of the newest desktop image (BGRA).
    shot: ID3D11Texture2D,
    dirty: bool,
    /// When the pending picture was acquired (Instant, Unix ms).
    acquired: (Instant, u64),
    has_frame: bool,
    vp: Option<Converter>,
    enc: Option<Encoder>,
    out_size: (u32, u32),
    fps: u32,
    start: Instant,
    last_encode: Instant,
    name: String,
    mf_started: bool,
}

impl Drop for WinBackend {
    fn drop(&mut self) {
        self.enc = None;
        self.vp = None;
        unsafe {
            if self.mf_started {
                let _ = MFShutdown();
            }
            timeEndPeriod(1);
        }
    }
}

/// Picks the adapter and output of the primary monitor (the one at 0,0), else the first attached one.
fn pick_output() -> Result<(IDXGIAdapter1, IDXGIOutput)> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().map_err(err("CreateDXGIFactory1"))?;
        let mut first = None;
        let mut i = 0;
        while let Ok(adapter) = factory.EnumAdapters1(i) {
            i += 1;
            let mut j = 0;
            while let Ok(output) = adapter.EnumOutputs(j) {
                j += 1;
                let Ok(d) = output.GetDesc() else { continue };
                if !d.AttachedToDesktop.as_bool() {
                    continue;
                }
                let r = d.DesktopCoordinates;
                if r.left == 0 && r.top == 0 {
                    return Ok((adapter, output));
                }
                if first.is_none() {
                    first = Some((adapter.clone(), output));
                }
            }
        }
        first.ok_or(Error::Win32("no display output"))
    }
}

impl WinBackend {
    pub(crate) fn new(cfg: &super::H264Config) -> Result<WinBackend> {
        unsafe {
            timeBeginPeriod(1);
            let r = Self::create(cfg);
            if r.is_err() {
                timeEndPeriod(1);
            }
            r
        }
    }

    unsafe fn create(cfg: &super::H264Config) -> Result<WinBackend> {
        unsafe {
            let (adapter, output) = pick_output()?;
            let desc = output.GetDesc().map_err(err("GetDesc"))?;
            let rc: RECT = desc.DesktopCoordinates;
            let source = ScreenRect {
                x: rc.left,
                y: rc.top,
                width: rc.right - rc.left,
                height: rc.bottom - rc.top,
            };
            let levels: [D3D_FEATURE_LEVEL; 2] = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
            let mut dev = None;
            let mut ctx = None;
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                Some(&mut ctx),
            )
            .map_err(err("D3D11CreateDevice"))?;
            let dev = dev.ok_or(Error::Win32("D3D11CreateDevice"))?;
            let ctx = ctx.ok_or(Error::Win32("D3D11CreateDevice"))?;
            if let Ok(mt) = ctx.cast::<ID3D11Multithread>() {
                let _ = mt.SetMultithreadProtected(true);
            }
            let out1: IDXGIOutput1 = output.cast().map_err(err("IDXGIOutput1"))?;
            let dup = out1.DuplicateOutput(&dev).map_err(err("DuplicateOutput"))?;
            let dd = dup.GetDesc();
            let native = (dd.ModeDesc.Width, dd.ModeDesc.Height);
            let tdesc = D3D11_TEXTURE2D_DESC {
                Width: native.0,
                Height: native.1,
                MipLevels: 1,
                ArraySize: 1,
                Format: dd.ModeDesc.Format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut shot = None;
            dev.CreateTexture2D(&tdesc, None, Some(&mut shot))
                .map_err(err("CreateTexture2D"))?;
            let shot = shot.ok_or(Error::Win32("CreateTexture2D"))?;
            MFStartup(MF_VERSION, MFSTARTUP_FULL).map_err(err("MFStartup"))?;
            let mut b = WinBackend {
                dev,
                ctx,
                dup,
                source,
                native,
                shot,
                dirty: false,
                acquired: (Instant::now(), 0),
                has_frame: false,
                vp: None,
                enc: None,
                out_size: (0, 0),
                fps: cfg.fps.clamp(1, 120),
                start: Instant::now(),
                last_encode: Instant::now() - Duration::from_secs(1),
                name: String::new(),
                mf_started: true,
            };
            b.out_size = fit_size(native, (cfg.width, cfg.height));
            b.rebuild(cfg.bitrate_kbps)?;
            Ok(b)
        }
    }

    /// (Re)creates the converter and encoder for `out_size`.
    fn rebuild(&mut self, kbps: u32) -> Result<()> {
        self.enc = None;
        self.vp = None;
        let vp = Converter::new(&self.dev, self.native, self.out_size)?;
        let enc = Encoder::new(&self.dev, self.out_size, self.fps, kbps)?;
        self.name = format!(
            "{} ({}) {}x{} [{}]",
            enc.name,
            if enc.hardware { "hardware" } else { "software" },
            self.out_size.0,
            self.out_size.1,
            rate_control_readback(enc.codec.as_ref())
        );
        self.vp = Some(vp);
        self.enc = Some(enc);
        Ok(())
    }

    fn encode_now(&mut self, ctl: &Control) -> Result<Option<EncodedFrame>> {
        let t0 = Instant::now();
        let wait_ms = t0.duration_since(self.acquired.0).as_secs_f32() * 1000.0;
        let (vp, enc) = match (self.vp.as_ref(), self.enc.as_mut()) {
            (Some(v), Some(e)) => (v, e),
            _ => return Err(Error::Win32("encoder missing")),
        };
        vp.convert(&self.ctx, &self.shot)?;
        let capture_ms = t0.elapsed().as_secs_f32() * 1000.0;
        let t1 = Instant::now();
        if ctl.idr.swap(false, std::sync::atomic::Ordering::Relaxed) {
            enc.force_keyframe();
        }
        enc.fps = self.fps;
        enc.set_bitrate(ctl.bitrate_kbps.load(std::sync::atomic::Ordering::Relaxed));
        let pts = self.start.elapsed();
        let data = enc.encode(&self.ctx, &vp.nv12, pts, self.fps)?;
        if std::mem::take(&mut enc.needs_idr) {
            ctl.idr.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        let encode_ms = t1.elapsed().as_secs_f32() * 1000.0;
        // paced from the start of this frame, so the rate is not encode time + interval
        self.last_encode = t0;
        self.dirty = false;
        Ok(data.map(|data| EncodedFrame {
            keyframe: annexb::is_keyframe(&data),
            data,
            width: self.out_size.0,
            height: self.out_size.1,
            pts_us: pts.as_micros() as u64,
            capture_ms,
            encode_ms,
            wait_ms,
            capture_unix_ms: self.acquired.1,
        }))
    }
}

impl Backend for WinBackend {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn source(&self) -> ScreenRect {
        self.source
    }

    fn poll(&mut self, ctl: &Control, wait: Duration) -> Result<Option<EncodedFrame>> {
        use std::sync::atomic::Ordering::Relaxed;
        // settings changed by the transport
        let want = fit_size(
            self.native,
            (ctl.width.load(Relaxed), ctl.height.load(Relaxed)),
        );
        self.fps = ctl.fps.load(Relaxed).clamp(1, 120);
        if want != self.out_size {
            self.out_size = want;
            self.rebuild(ctl.bitrate_kbps.load(Relaxed))?;
            ctl.idr.store(true, Relaxed);
            self.dirty = self.has_frame;
        }
        let interval = Duration::from_micros(1_000_000 / self.fps as u64);
        let deadline = Instant::now() + wait;
        loop {
            let due = self.last_encode + interval;
            let now = Instant::now();
            if self.dirty && now >= due {
                return self.encode_now(ctl);
            }
            if self.has_frame
                && ctl.idr.load(Relaxed)
                && now >= due
                && self.last_encode.elapsed() > interval
            {
                // a keyframe on an idle screen: re-encode the last image
                return self.encode_now(ctl);
            }
            if now >= deadline {
                return Ok(None);
            }
            let limit = if self.dirty { due } else { deadline };
            let ms = limit
                .saturating_duration_since(now)
                .as_millis()
                .clamp(1, 1000) as u32;
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res: Option<IDXGIResource> = None;
            let r = unsafe { self.dup.AcquireNextFrame(ms, &mut info, &mut res) };
            match r {
                Ok(()) => {
                    if let Some(tex) = res.and_then(|r| r.cast::<ID3D11Texture2D>().ok()) {
                        if info.LastPresentTime != 0 || info.AccumulatedFrames > 0 {
                            unsafe { self.ctx.CopyResource(&self.shot, &tex) };
                            if !self.dirty {
                                self.acquired = (Instant::now(), crate::host::now_ms());
                            }
                            self.dirty = true;
                            self.has_frame = true;
                        }
                    }
                    unsafe {
                        let _ = self.dup.ReleaseFrame();
                    }
                }
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {}
                Err(e) => return Err(Error::Protocol(format!("AcquireNextFrame: {e}"))),
            }
        }
    }
}

/// BGRA desktop image to NV12 at the encode size, on the GPU.
struct Converter {
    vctx: ID3D11VideoContext,
    vdev: ID3D11VideoDevice,
    en: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
    nv12: ID3D11Texture2D,
    out_view: ID3D11VideoProcessorOutputView,
    in_view: std::cell::RefCell<Option<(usize, ID3D11VideoProcessorInputView)>>,
}

impl Converter {
    fn new(dev: &ID3D11Device, native: (u32, u32), size: (u32, u32)) -> Result<Converter> {
        unsafe {
            let vdev: ID3D11VideoDevice = dev.cast().map_err(err("ID3D11VideoDevice"))?;
            let immediate = dev
                .GetImmediateContext()
                .map_err(err("GetImmediateContext"))?;
            let vctx: ID3D11VideoContext = immediate.cast().map_err(err("ID3D11VideoContext"))?;
            let cd = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: DXGI_RATIONAL {
                    Numerator: 60,
                    Denominator: 1,
                },
                InputWidth: native.0,
                InputHeight: native.1,
                OutputFrameRate: DXGI_RATIONAL {
                    Numerator: 60,
                    Denominator: 1,
                },
                OutputWidth: size.0,
                OutputHeight: size.1,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            };
            let en = vdev
                .CreateVideoProcessorEnumerator(&cd)
                .map_err(err("CreateVideoProcessorEnumerator"))?;
            let vp = vdev
                .CreateVideoProcessor(&en, 0)
                .map_err(err("CreateVideoProcessor"))?;
            let td = D3D11_TEXTURE2D_DESC {
                Width: size.0,
                Height: size.1,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut nv12 = None;
            dev.CreateTexture2D(&td, None, Some(&mut nv12))
                .map_err(err("CreateTexture2D(NV12)"))?;
            let nv12 = nv12.ok_or(Error::Win32("CreateTexture2D(NV12)"))?;
            let ovd = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                },
            };
            let mut out_view = None;
            vdev.CreateVideoProcessorOutputView(&nv12, &en, &ovd, Some(&mut out_view))
                .map_err(err("CreateVideoProcessorOutputView"))?;
            let out_view = out_view.ok_or(Error::Win32("CreateVideoProcessorOutputView"))?;
            // RGB in full range (0-255), YCbCr out as BT.709 limited range (16-235): the convention the
            // viewer decodes with (also written into the stream's VUI by the encoder when it can).
            let rgb_in = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 1 << 4 };
            let yuv_out = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                _bitfield: (1 << 2) | (2 << 4),
            };
            vctx.VideoProcessorSetStreamColorSpace(&vp, 0, &rgb_in);
            vctx.VideoProcessorSetOutputColorSpace(&vp, &yuv_out);
            vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
            Ok(Converter {
                vctx,
                vdev,
                en,
                vp,
                nv12,
                out_view,
                in_view: std::cell::RefCell::new(None),
            })
        }
    }

    fn convert(&self, _ctx: &ID3D11DeviceContext, shot: &ID3D11Texture2D) -> Result<()> {
        unsafe {
            // one input view per source texture (the backend keeps a single private copy)
            let key = shot.as_raw() as usize;
            let mut slot = self.in_view.borrow_mut();
            if slot.as_ref().is_none_or(|(k, _)| *k != key) {
                let ivd = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                    FourCC: 0,
                    ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPIV {
                            MipSlice: 0,
                            ArraySlice: 0,
                        },
                    },
                };
                let mut v = None;
                self.vdev
                    .CreateVideoProcessorInputView(shot, &self.en, &ivd, Some(&mut v))
                    .map_err(err("CreateVideoProcessorInputView"))?;
                *slot = Some((key, v.ok_or(Error::Win32("CreateVideoProcessorInputView"))?));
            }
            let view = slot.as_ref().map(|(_, v)| v.clone());
            let stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                OutputIndex: 0,
                InputFrameOrField: 0,
                PastFrames: 0,
                FutureFrames: 0,
                ppPastSurfaces: std::ptr::null_mut(),
                pInputSurface: ManuallyDrop::new(view),
                ppFutureSurfaces: std::ptr::null_mut(),
                ppPastSurfacesRight: std::ptr::null_mut(),
                pInputSurfaceRight: ManuallyDrop::new(None),
                ppFutureSurfacesRight: std::ptr::null_mut(),
            };
            let r = self.vctx.VideoProcessorBlt(
                &self.vp,
                &self.out_view,
                0,
                std::slice::from_ref(&stream),
            );
            drop(ManuallyDrop::into_inner(stream.pInputSurface));
            r.map_err(err("VideoProcessorBlt"))
        }
    }
}

struct Encoder {
    mft: IMFTransform,
    events: Option<IMFMediaEventGenerator>,
    codec: Option<ICodecAPI>,
    hardware: bool,
    /// The MFT reads D3D11 textures (otherwise NV12 is copied through system memory).
    texture_input: bool,
    name: String,
    size: (u32, u32),
    provides_samples: bool,
    out_bytes: u32,
    header: Vec<u8>,
    need_input: u32,
    kbps: u32,
    fps: u32,
    staging: Option<ID3D11Texture2D>,
    dev: ID3D11Device,
    /// An output was dropped: the next frame must be an IDR.
    pub needs_idr: bool,
    _mgr: Option<IMFDXGIDeviceManager>,
}

fn get_u32(c: &ICodecAPI, k: &GUID) -> Option<u32> {
    unsafe {
        let v = c.GetValue(k).ok()?;
        let d = &v.Anonymous.Anonymous;
        Some(d.Anonymous.ulVal)
    }
}

/// Rate control for a low-latency stream: constant bit rate with a one-frame buffer, no periodic keyframes
/// (the transport asks for them), no temporal layers, no B-frames.
fn apply_rate_control(codec: Option<&ICodecAPI>, kbps: u32, fps: u32) {
    let Some(c) = codec else { return };
    let set = |k: &GUID, v: VARIANT| unsafe {
        let _ = c.SetValue(k, &v);
    };
    let bps = kbps.max(100) * 1000;
    set(&CODECAPI_AVLowLatencyMode, var_bool(true));
    set(&CODECAPI_AVEncCommonRealTime, var_u32(1u32));
    set(&CODECAPI_AVEncCommonRateControlMode, var_u32(0u32)); // CBR
    set(&CODECAPI_AVEncCommonMeanBitRate, var_u32(bps));
    set(&CODECAPI_AVEncCommonMaxBitRate, var_u32(bps));
    // video buffering verifier: about one and a half frames, so no frame is much bigger than the average
    set(
        &CODECAPI_AVEncCommonBufferSize,
        var_u32((bps / fps.max(1)).max(8_000) * 3 / 2),
    );
    set(&CODECAPI_AVEncMPVDefaultBPictureCount, var_u32(0u32));
    set(&CODECAPI_AVEncMPVGOPSize, var_u32(u32::MAX)); // IDRs only on request
    set(&CODECAPI_AVEncVideoTemporalLayerCount, var_u32(1u32));
    set(&CODECAPI_AVEncCommonQualityVsSpeed, var_u32(30u32));
}

/// What the encoder reports for the settings above (for logs).
fn rate_control_readback(codec: Option<&ICodecAPI>) -> String {
    let Some(c) = codec else {
        return "no ICodecAPI".into();
    };
    let g = |k: &GUID| get_u32(c, k).map_or("?".to_string(), |v| v.to_string());
    format!(
        "rc={} mean={} max={} buf={} gop={} layers={}",
        g(&CODECAPI_AVEncCommonRateControlMode),
        g(&CODECAPI_AVEncCommonMeanBitRate),
        g(&CODECAPI_AVEncCommonMaxBitRate),
        g(&CODECAPI_AVEncCommonBufferSize),
        g(&CODECAPI_AVEncMPVGOPSize),
        g(&CODECAPI_AVEncVideoTemporalLayerCount),
    )
}

fn set_u32(a: &IMFAttributes, k: &GUID, v: u32) {
    unsafe {
        let _ = a.SetUINT32(k, v);
    }
}

fn media_type(
    subtype: &GUID,
    size: (u32, u32),
    fps: u32,
    kbps: Option<u32>,
    profile: u32,
    color: bool,
) -> Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType().map_err(err("MFCreateMediaType"))?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(err("major"))?;
        t.SetGUID(&MF_MT_SUBTYPE, subtype).map_err(err("subtype"))?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pack(size.0, size.1))
            .map_err(err("size"))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, pack(fps, 1))
            .map_err(err("rate"))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))
            .map_err(err("par"))?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(err("interlace"))?;
        if let Some(k) = kbps {
            t.SetUINT32(&MF_MT_AVG_BITRATE, k * 1000)
                .map_err(err("bitrate"))?;
        }
        if profile != 0 {
            t.SetUINT32(&MF_MT_MPEG2_PROFILE, profile)
                .map_err(err("profile"))?;
        }
        if color {
            let _ = t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32);
            let _ = t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32);
            let _ = t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32);
            let _ = t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32);
        }
        Ok(t)
    }
}

impl Encoder {
    fn new(dev: &ID3D11Device, size: (u32, u32), fps: u32, kbps: u32) -> Result<Encoder> {
        let mut last = Error::Win32("no H.264 encoder");
        // hardware first, then the software MFT
        for hardware in [true, false] {
            let flags = if hardware {
                MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER
            } else {
                MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER
            };
            let out = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: MFVideoFormat_H264,
            };
            let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut count = 0u32;
            let r = unsafe {
                MFTEnumEx(
                    MFT_CATEGORY_VIDEO_ENCODER,
                    flags,
                    None,
                    Some(&out),
                    &mut list,
                    &mut count,
                )
            };
            if r.is_err() || list.is_null() {
                continue;
            }
            let acts: Vec<Option<IMFActivate>> = (0..count as usize)
                .map(|i| unsafe { std::ptr::read(list.add(i)) })
                .collect();
            unsafe { windows::Win32::System::Com::CoTaskMemFree(Some(list as *const _)) };
            for act in acts.into_iter().flatten() {
                match Self::open(dev, &act, hardware, size, fps, kbps) {
                    Ok(e) => return Ok(e),
                    Err(e) => last = e,
                }
            }
        }
        Err(last)
    }

    fn open(
        dev: &ID3D11Device,
        act: &IMFActivate,
        hardware: bool,
        size: (u32, u32),
        fps: u32,
        kbps: u32,
    ) -> Result<Encoder> {
        unsafe {
            let name = {
                let mut buf = [0u16; 128];
                let mut n = 0u32;
                if act
                    .GetString(&MFT_FRIENDLY_NAME_Attribute, &mut buf, Some(&mut n))
                    .is_ok()
                {
                    String::from_utf16_lossy(&buf[..(n as usize).min(128)])
                } else {
                    "H.264 encoder".to_string()
                }
            };
            let mft: IMFTransform = act.ActivateObject().map_err(err("ActivateObject"))?;
            let attrs = mft.GetAttributes().ok();
            let mut is_async = false;
            if let Some(a) = &attrs {
                if a.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) == 1 {
                    set_u32(a, &MF_TRANSFORM_ASYNC_UNLOCK, 1);
                    is_async = true;
                }
                // lowest latency for hardware MFTs that read it
                set_u32(a, &MF_LOW_LATENCY, 1);
            }
            let mut mgr_keep = None;
            let mut texture_input = false;
            let d3d_aware = attrs
                .as_ref()
                .map(|a| a.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) == 1)
                .unwrap_or(false);
            if hardware && d3d_aware {
                let mut token = 0u32;
                let mut mgr: Option<IMFDXGIDeviceManager> = None;
                MFCreateDXGIDeviceManager(&mut token, &mut mgr).map_err(err("DeviceManager"))?;
                let mgr = mgr.ok_or(Error::Win32("MFCreateDXGIDeviceManager"))?;
                mgr.ResetDevice(dev, token).map_err(err("ResetDevice"))?;
                if mft
                    .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, mgr.as_raw() as usize)
                    .is_ok()
                {
                    texture_input = true;
                    mgr_keep = Some(mgr);
                }
            }
            let codec: Option<ICodecAPI> = mft.cast().ok();
            apply_rate_control(codec.as_ref(), kbps, fps);
            // types: output first (the encoder derives its input from it)
            let mut done = false;
            for (profile, color) in [(77u32, true), (77, false), (66, false), (0, false)] {
                let o = media_type(&MFVideoFormat_H264, size, fps, Some(kbps), profile, color)?;
                if mft.SetOutputType(0, &o, 0).is_ok() {
                    done = true;
                    break;
                }
            }
            if !done {
                return Err(Error::Protocol(format!("{name}: output type refused")));
            }
            let mut input_ok = false;
            for color in [true, false] {
                let i = media_type(&MFVideoFormat_NV12, size, fps, None, 0, color)?;
                if mft.SetInputType(0, &i, 0).is_ok() {
                    input_ok = true;
                    break;
                }
            }
            if !input_ok {
                return Err(Error::Protocol(format!("{name}: NV12 input refused")));
            }
            // some encoders reset these when the output type is set: apply again, then read back
            apply_rate_control(codec.as_ref(), kbps, fps);
            let _ = mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
            let info = mft
                .GetOutputStreamInfo(0)
                .map_err(err("OutputStreamInfo"))?;
            let provides_samples = info.dwFlags
                & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32
                    | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32)
                != 0;
            let mut header = Vec::new();
            if let Ok(t) = mft.GetOutputCurrentType(0) {
                let mut buf = [0u8; 512];
                let mut n = 0u32;
                if t.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut buf, Some(&mut n))
                    .is_ok()
                {
                    let b = &buf[..(n as usize).min(512)];
                    if annexb::has_param_sets(b) {
                        header = b.to_vec();
                    }
                }
            }
            let events = if is_async { mft.cast().ok() } else { None };
            Ok(Encoder {
                mft,
                events,
                codec,
                hardware,
                texture_input,
                name,
                size,
                provides_samples,
                out_bytes: info.cbSize.max(size.0 * size.1),
                header,
                need_input: 0,
                kbps,
                fps,
                staging: None,
                dev: dev.clone(),
                needs_idr: false,
                _mgr: mgr_keep,
            })
        }
    }

    fn force_keyframe(&mut self) {
        if let Some(c) = &self.codec {
            unsafe {
                let _ = c.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &var_u32(1u32));
            }
        }
    }

    fn set_bitrate(&mut self, kbps: u32) {
        if kbps == self.kbps {
            return;
        }
        self.kbps = kbps;
        if let Some(c) = &self.codec {
            unsafe {
                let bps = kbps * 1000;
                let _ = c.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &var_u32(bps));
                let _ = c.SetValue(&CODECAPI_AVEncCommonMaxBitRate, &var_u32(bps));
                let _ = c.SetValue(
                    &CODECAPI_AVEncCommonBufferSize,
                    &var_u32((bps / self.fps.max(1)).max(8_000) * 3 / 2),
                );
            }
        }
    }

    fn input_sample(
        &mut self,
        ctx: &ID3D11DeviceContext,
        nv12: &ID3D11Texture2D,
        pts: Duration,
        fps: u32,
    ) -> Result<IMFSample> {
        unsafe {
            let buffer = if self.texture_input {
                MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, nv12, 0, false)
                    .map_err(err("MFCreateDXGISurfaceBuffer"))?
            } else {
                self.system_buffer(ctx, nv12)?
            };
            let s = MFCreateSample().map_err(err("MFCreateSample"))?;
            s.AddBuffer(&buffer).map_err(err("AddBuffer"))?;
            s.SetSampleTime((pts.as_nanos() / 100) as i64)
                .map_err(err("SetSampleTime"))?;
            s.SetSampleDuration(10_000_000 / fps.max(1) as i64)
                .map_err(err("SetSampleDuration"))?;
            Ok(s)
        }
    }

    /// Software MFT: read the NV12 texture back into a tightly packed memory buffer.
    fn system_buffer(
        &mut self,
        ctx: &ID3D11DeviceContext,
        nv12: &ID3D11Texture2D,
    ) -> Result<IMFMediaBuffer> {
        unsafe {
            let (w, h) = (self.size.0 as usize, self.size.1 as usize);
            if self.staging.is_none() {
                let mut d = D3D11_TEXTURE2D_DESC::default();
                nv12.GetDesc(&mut d);
                d.Usage = D3D11_USAGE_STAGING;
                d.BindFlags = 0;
                d.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                d.MiscFlags = 0;
                let mut t = None;
                self.dev
                    .CreateTexture2D(&d, None, Some(&mut t))
                    .map_err(err("staging texture"))?;
                self.staging = t;
            }
            let st = self.staging.as_ref().ok_or(Error::Win32("staging"))?;
            ctx.CopyResource(st, nv12);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(st, 0, D3D11_MAP_READ, 0, Some(&mut m))
                .map_err(err("Map"))?;
            let total = w * h * 3 / 2;
            let buf = MFCreateMemoryBuffer(total as u32).map_err(err("MFCreateMemoryBuffer"))?;
            let mut dst = std::ptr::null_mut();
            buf.Lock(&mut dst, None, None).map_err(err("Lock"))?;
            let pitch = m.RowPitch as usize;
            let src = m.pData as *const u8;
            for y in 0..h {
                std::ptr::copy_nonoverlapping(src.add(y * pitch), dst.add(y * w), w);
            }
            let uv_src = src.add(pitch * h);
            for y in 0..h / 2 {
                std::ptr::copy_nonoverlapping(uv_src.add(y * pitch), dst.add(w * h + y * w), w);
            }
            let _ = buf.Unlock();
            ctx.Unmap(st, 0);
            let _ = buf.SetCurrentLength(total as u32);
            Ok(buf)
        }
    }

    /// Submits one frame and returns its access unit (`None` while the encoder is still warming up).
    fn encode(
        &mut self,
        ctx: &ID3D11DeviceContext,
        nv12: &ID3D11Texture2D,
        pts: Duration,
        fps: u32,
    ) -> Result<Option<Vec<u8>>> {
        let sample = self.input_sample(ctx, nv12, pts, fps)?;
        let data = if self.events.is_some() {
            self.encode_async(&sample)?
        } else {
            self.encode_sync(&sample)?
        };
        Ok(data.map(|d| annexb::with_param_sets(d, &self.header)))
    }

    fn encode_sync(&mut self, sample: &IMFSample) -> Result<Option<Vec<u8>>> {
        unsafe {
            self.mft
                .ProcessInput(0, sample, 0)
                .map_err(err("ProcessInput"))?;
            let mut result = None;
            loop {
                match self.pull_output() {
                    Ok(Some(d)) => result = Some(d),
                    Ok(None) => break,
                    Err(e) => return Err(e),
                }
            }
            Ok(result)
        }
    }

    /// One `ProcessOutput`: `Ok(None)` when the MFT wants more input.
    fn pull_output(&mut self) -> Result<Option<Vec<u8>>> {
        unsafe {
            let own = if self.provides_samples {
                None
            } else {
                let s = MFCreateSample().map_err(err("MFCreateSample"))?;
                let b =
                    MFCreateMemoryBuffer(self.out_bytes).map_err(err("MFCreateMemoryBuffer"))?;
                s.AddBuffer(&b).map_err(err("AddBuffer"))?;
                Some(s)
            };
            let mut out = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(own),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            }];
            let mut status = 0u32;
            let r = self.mft.ProcessOutput(0, &mut out, &mut status);
            let sample = ManuallyDrop::take(&mut out[0].pSample);
            let _ = ManuallyDrop::take(&mut out[0].pEvents);
            match r {
                Ok(()) => {
                    let Some(s) = sample else { return Ok(None) };
                    let b = s
                        .ConvertToContiguousBuffer()
                        .map_err(err("ConvertToContiguousBuffer"))?;
                    let mut p = std::ptr::null_mut();
                    let mut len = 0u32;
                    b.Lock(&mut p, None, Some(&mut len)).map_err(err("Lock"))?;
                    let v = std::slice::from_raw_parts(p, len as usize).to_vec();
                    let _ = b.Unlock();
                    Ok(Some(v))
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(None),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    // the encoder renegotiated its output type: accept it and retry
                    if let Ok(t) = self.mft.GetOutputAvailableType(0, 0) {
                        let _ = self.mft.SetOutputType(0, &t, 0);
                    }
                    self.pull_output()
                }
                Err(e) => Err(Error::Protocol(format!("ProcessOutput: {e}"))),
            }
        }
    }

    fn encode_async(&mut self, sample: &IMFSample) -> Result<Option<Vec<u8>>> {
        let events = self.events.clone().ok_or(Error::Win32("events"))?;
        let deadline = Instant::now() + Duration::from_millis(250);
        let mut fed = false;
        let mut result = None;
        loop {
            if fed && result.is_some() {
                return Ok(result);
            }
            if Instant::now() > deadline {
                return if fed {
                    Err(Error::Win32("encoder timed out"))
                } else {
                    Ok(None)
                };
            }
            if !fed && self.need_input > 0 {
                unsafe {
                    self.mft
                        .ProcessInput(0, sample, 0)
                        .map_err(err("ProcessInput"))?;
                }
                self.need_input -= 1;
                fed = true;
                continue;
            }
            let ev = unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) };
            match ev {
                Ok(e) => {
                    let ty = unsafe { e.GetType().unwrap_or(0) };
                    if ty == METransformNeedInput.0 as u32 {
                        self.need_input += 1;
                    } else if ty == METransformHaveOutput.0 as u32 {
                        if let Some(d) = self.pull_output()? {
                            if fed {
                                result = Some(d);
                            } else {
                                // output of an earlier frame that timed out: the viewer never got
                                // it, so the stream must restart from an IDR
                                self.needs_idr = true;
                            }
                        }
                    }
                }
                Err(_) => std::thread::sleep(Duration::from_micros(150)),
            }
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, 0);
        }
    }
}
