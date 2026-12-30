//! macOS backend: ScreenCaptureKit (GPU-scaled 420v IOSurface frames, no cursor) straight into a
//! VideoToolbox hardware H.264 session. The pixel buffer goes from the capture to the encoder
//! without a CPU copy.
//!
//! Only the C entry points of CoreMedia, CoreVideo and VideoToolbox are declared by hand; the
//! Objective-C side (ScreenCaptureKit) uses the `objc2` bindings.

use std::ffi::c_void;
use std::ptr;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, AllocAnyThread, DefinedClass};
use objc2_core_media::{CMSampleBuffer, CMTime, CMTimeFlags};
use objc2_foundation::NSError;
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCShareableContent, SCStream, SCStreamConfiguration,
    SCStreamOutput, SCStreamOutputType,
};

use super::annexb;
use super::{fit_size, Backend, Control, EncodedFrame};
use crate::capture::ScreenRect;
use crate::{Error, Result};

type CFTypeRef = *const c_void;
type OSStatus = i32;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFBooleanTrue: CFTypeRef;
    static kCFBooleanFalse: CFTypeRef;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    static kCFTypeArrayCallBacks: c_void;
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
    fn CFNumberCreate(alloc: CFTypeRef, kind: isize, value: *const c_void) -> CFTypeRef;
    fn CFArrayCreate(
        alloc: CFTypeRef,
        values: *const CFTypeRef,
        n: isize,
        cb: *const c_void,
    ) -> CFTypeRef;
    fn CFDictionaryCreate(
        alloc: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        n: isize,
        kcb: *const c_void,
        vcb: *const c_void,
    ) -> CFTypeRef;
    fn CFArrayGetCount(a: CFTypeRef) -> isize;
    fn CFArrayGetValueAtIndex(a: CFTypeRef, i: isize) -> CFTypeRef;
    fn CFDictionaryContainsKey(d: CFTypeRef, key: CFTypeRef) -> u8;
}

#[link(name = "CoreMedia", kind = "framework")]
extern "C" {
    static kCMSampleAttachmentKey_NotSync: CFTypeRef;
    fn CMSampleBufferGetImageBuffer(sb: *const c_void) -> CFTypeRef;
    fn CMSampleBufferGetDataBuffer(sb: *const c_void) -> CFTypeRef;
    fn CMSampleBufferGetFormatDescription(sb: *const c_void) -> CFTypeRef;
    fn CMSampleBufferGetSampleAttachmentsArray(sb: *const c_void, create: u8) -> CFTypeRef;
    fn CMBlockBufferGetDataPointer(
        bb: CFTypeRef,
        offset: usize,
        length_at_offset: *mut usize,
        total_length: *mut usize,
        data: *mut *mut u8,
    ) -> OSStatus;
    fn CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
        fd: CFTypeRef,
        index: usize,
        ptr: *mut *const u8,
        size: *mut usize,
        count: *mut usize,
        nal_header_length: *mut i32,
    ) -> OSStatus;
}

#[link(name = "CoreVideo", kind = "framework")]
extern "C" {}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGMainDisplayID() -> u32;
    fn CGDisplayCopyDisplayMode(display: u32) -> CFTypeRef;
    fn CGDisplayModeGetPixelWidth(mode: CFTypeRef) -> usize;
    fn CGDisplayModeGetPixelHeight(mode: CFTypeRef) -> usize;
    fn CGDisplayModeRelease(mode: CFTypeRef);
}

type VtOutputCallback = extern "C" fn(
    refcon: *mut c_void,
    source_refcon: *mut c_void,
    status: OSStatus,
    flags: u32,
    sample: *const c_void,
);

#[link(name = "VideoToolbox", kind = "framework")]
extern "C" {
    static kVTCompressionPropertyKey_RealTime: CFTypeRef;
    static kVTCompressionPropertyKey_AllowFrameReordering: CFTypeRef;
    static kVTCompressionPropertyKey_ProfileLevel: CFTypeRef;
    static kVTCompressionPropertyKey_AverageBitRate: CFTypeRef;
    static kVTCompressionPropertyKey_DataRateLimits: CFTypeRef;
    static kVTCompressionPropertyKey_ExpectedFrameRate: CFTypeRef;
    static kVTCompressionPropertyKey_MaxFrameDelayCount: CFTypeRef;
    static kVTCompressionPropertyKey_MaxKeyFrameInterval: CFTypeRef;
    static kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration: CFTypeRef;
    static kVTCompressionPropertyKey_UsingHardwareAcceleratedVideoEncoder: CFTypeRef;
    static kVTProfileLevel_H264_Main_AutoLevel: CFTypeRef;
    static kVTEncodeFrameOptionKey_ForceKeyFrame: CFTypeRef;
    fn VTCompressionSessionCreate(
        alloc: CFTypeRef,
        width: i32,
        height: i32,
        codec: u32,
        encoder_spec: CFTypeRef,
        source_attrs: CFTypeRef,
        compressed_alloc: CFTypeRef,
        callback: VtOutputCallback,
        refcon: *mut c_void,
        session: *mut CFTypeRef,
    ) -> OSStatus;
    fn VTSessionSetProperty(session: CFTypeRef, key: CFTypeRef, value: CFTypeRef) -> OSStatus;
    fn VTSessionCopyProperty(
        session: CFTypeRef,
        key: CFTypeRef,
        alloc: CFTypeRef,
        value: *mut CFTypeRef,
    ) -> OSStatus;
    fn VTCompressionSessionPrepareToEncodeFrames(session: CFTypeRef) -> OSStatus;
    fn VTCompressionSessionEncodeFrame(
        session: CFTypeRef,
        image: CFTypeRef,
        pts: CMTime,
        duration: CMTime,
        props: CFTypeRef,
        source_refcon: *mut c_void,
        info_flags: *mut u32,
    ) -> OSStatus;
    fn VTCompressionSessionCompleteFrames(session: CFTypeRef, until: CMTime) -> OSStatus;
    fn VTCompressionSessionInvalidate(session: CFTypeRef);
}

const K_CODEC_H264: u32 = 0x6176_6331; // 'avc1'
const K_420V: u32 = 0x3432_3076; // kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
const K_NUMBER_SINT32: isize = 3;
const K_NUMBER_FLOAT64: isize = 6;

/// An owned CoreFoundation reference.
struct Cf(CFTypeRef);
// SAFETY: CF objects used here (pixel buffers, sessions) may be used from any thread.
unsafe impl Send for Cf {}
unsafe impl Sync for Cf {}
impl Drop for Cf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

fn cf_i32(v: i32) -> Cf {
    Cf(unsafe {
        CFNumberCreate(
            ptr::null(),
            K_NUMBER_SINT32,
            &v as *const i32 as *const c_void,
        )
    })
}

fn cf_f64(v: f64) -> Cf {
    Cf(unsafe {
        CFNumberCreate(
            ptr::null(),
            K_NUMBER_FLOAT64,
            &v as *const f64 as *const c_void,
        )
    })
}

fn vt_set(session: CFTypeRef, key: CFTypeRef, value: CFTypeRef) {
    // Optional properties: an encoder that does not know one simply ignores it.
    unsafe { VTSessionSetProperty(session, key, value) };
}

fn status(what: &'static str, s: OSStatus) -> Result<()> {
    if s == 0 {
        Ok(())
    } else {
        Err(Error::Protocol(format!("{what}: OSStatus {s}")))
    }
}

/// The newest captured frame; older ones are dropped, so the encoder never works on stale images.
struct Shared {
    slot: Mutex<Option<(Cf, Instant)>>,
    cv: Condvar,
}

struct Ivars(Arc<Shared>);

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "KeyMateStreamOutput"]
    #[ivars = Ivars]
    struct StreamOutput;

    unsafe impl NSObjectProtocol for StreamOutput {}

    unsafe impl SCStreamOutput for StreamOutput {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn stream_did_output(
            &self,
            _stream: &SCStream,
            sample: &CMSampleBuffer,
            kind: SCStreamOutputType,
        ) {
            if kind != SCStreamOutputType::Screen {
                return;
            }
            let sb = sample as *const CMSampleBuffer as *const c_void;
            // Status frames (idle, blank) carry no image.
            let img = unsafe { CMSampleBufferGetImageBuffer(sb) };
            if img.is_null() {
                return;
            }
            let img = Cf(unsafe { CFRetain(img) });
            let shared = &self.ivars().0;
            *shared.slot.lock().unwrap_or_else(|e| e.into_inner()) = Some((img, Instant::now()));
            shared.cv.notify_one();
        }
    }
);

impl StreamOutput {
    fn new(shared: Arc<Shared>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(Ivars(shared));
        unsafe { msg_send![super(this), init] }
    }
}

/// What the VideoToolbox callback hands back.
struct EncOut {
    tx: Sender<(Vec<u8>, bool)>,
}

extern "C" fn vt_callback(
    refcon: *mut c_void,
    _source: *mut c_void,
    status: OSStatus,
    _flags: u32,
    sample: *const c_void,
) {
    if status != 0 || sample.is_null() || refcon.is_null() {
        return;
    }
    let out = unsafe { &*(refcon as *const EncOut) };
    unsafe {
        let bb = CMSampleBufferGetDataBuffer(sample);
        if bb.is_null() {
            return;
        }
        let (mut at, mut total, mut data) = (0usize, 0usize, ptr::null_mut::<u8>());
        if CMBlockBufferGetDataPointer(bb, 0, &mut at, &mut total, &mut data) != 0 || data.is_null()
        {
            return;
        }
        let avcc = std::slice::from_raw_parts(data, at.min(total));
        let fd = CMSampleBufferGetFormatDescription(sample);
        let mut nal_len = 4i32;
        let mut params = Vec::new();
        let mut count = 0usize;
        if !fd.is_null() {
            let (mut p, mut sz) = (ptr::null::<u8>(), 0usize);
            if CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                fd,
                0,
                &mut p,
                &mut sz,
                &mut count,
                &mut nal_len,
            ) == 0
            {
                let mut ignored = 0usize;
                for i in 0..count {
                    if CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                        fd,
                        i,
                        &mut p,
                        &mut sz,
                        &mut ignored,
                        &mut nal_len,
                    ) == 0
                        && !p.is_null()
                    {
                        params.extend_from_slice(&[0, 0, 0, 1]);
                        params.extend_from_slice(std::slice::from_raw_parts(p, sz));
                    }
                }
            }
        }
        let annexb = annexb::avcc_to_annexb(avcc, nal_len as usize, &[], false);
        let attachments = CMSampleBufferGetSampleAttachmentsArray(sample, 0);
        let not_sync = !attachments.is_null()
            && CFArrayGetCount(attachments) > 0
            && CFDictionaryContainsKey(
                CFArrayGetValueAtIndex(attachments, 0),
                kCMSampleAttachmentKey_NotSync,
            ) != 0;
        let key = !not_sync && annexb::is_keyframe(&annexb);
        let data = if key {
            annexb::with_param_sets(annexb, &params)
        } else {
            annexb
        };
        let _ = out.tx.send((data, key));
    }
}

struct Encoder {
    session: Cf,
    rx: Receiver<(Vec<u8>, bool)>,
    _out: Box<EncOut>,
    bitrate_kbps: u32,
    /// VideoToolbox reports a hardware encoder for this session.
    hardware: bool,
}

impl Encoder {
    fn new(size: (u32, u32), fps: u32, bitrate_kbps: u32) -> Result<Encoder> {
        let (tx, rx) = mpsc::channel();
        let mut out = Box::new(EncOut { tx });
        let mut session: CFTypeRef = ptr::null();
        unsafe {
            status(
                "VTCompressionSessionCreate",
                VTCompressionSessionCreate(
                    ptr::null(),
                    size.0 as i32,
                    size.1 as i32,
                    K_CODEC_H264,
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    vt_callback,
                    &mut *out as *mut EncOut as *mut c_void,
                    &mut session,
                ),
            )?;
        }
        let session = Cf(session);
        unsafe {
            vt_set(
                session.0,
                kVTCompressionPropertyKey_RealTime,
                kCFBooleanTrue,
            );
            vt_set(
                session.0,
                kVTCompressionPropertyKey_AllowFrameReordering,
                kCFBooleanFalse,
            );
            vt_set(
                session.0,
                kVTCompressionPropertyKey_ProfileLevel,
                kVTProfileLevel_H264_Main_AutoLevel,
            );
            vt_set(
                session.0,
                kVTCompressionPropertyKey_ExpectedFrameRate,
                cf_i32(fps as i32).0,
            );
            // Emit every frame as soon as it is encoded: no look-ahead delay.
            vt_set(
                session.0,
                kVTCompressionPropertyKey_MaxFrameDelayCount,
                cf_i32(0).0,
            );
            // Keyframes only on request (plus one every 20 s as a safety net).
            vt_set(
                session.0,
                kVTCompressionPropertyKey_MaxKeyFrameInterval,
                cf_i32((fps * 20) as i32).0,
            );
            vt_set(
                session.0,
                kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration,
                cf_i32(20).0,
            );
        }
        let mut enc = Encoder {
            session,
            rx,
            _out: out,
            bitrate_kbps: 0,
            hardware: false,
        };
        enc.set_bitrate(bitrate_kbps);
        unsafe { VTCompressionSessionPrepareToEncodeFrames(enc.session.0) };
        let mut hw: CFTypeRef = ptr::null();
        let st = unsafe {
            VTSessionCopyProperty(
                enc.session.0,
                kVTCompressionPropertyKey_UsingHardwareAcceleratedVideoEncoder,
                ptr::null(),
                &mut hw,
            )
        };
        if st == 0 && !hw.is_null() {
            enc.hardware = hw == unsafe { kCFBooleanTrue };
            unsafe { CFRelease(hw) };
        }
        if !enc.hardware {
            eprintln!(
                "remote: VideoToolbox is encoding H.264 in software ({}x{})",
                size.0, size.1
            );
        }
        Ok(enc)
    }

    fn set_bitrate(&mut self, kbps: u32) {
        if kbps == self.bitrate_kbps {
            return;
        }
        self.bitrate_kbps = kbps;
        let bps = (kbps as i64 * 1000).min(i32::MAX as i64) as i32;
        unsafe {
            vt_set(
                self.session.0,
                kVTCompressionPropertyKey_AverageBitRate,
                cf_i32(bps).0,
            );
            // Hard cap: at most 1.15x the average over any half second (keeps the stream near the target).
            let bytes = cf_i32(bps / 8 * 23 / 40);
            let secs = cf_f64(0.5);
            let items = [bytes.0, secs.0];
            let arr = Cf(CFArrayCreate(
                ptr::null(),
                items.as_ptr(),
                2,
                &kCFTypeArrayCallBacks,
            ));
            vt_set(
                self.session.0,
                kVTCompressionPropertyKey_DataRateLimits,
                arr.0,
            );
        }
    }

    /// Encodes one pixel buffer and waits for the access unit (the hardware encoder answers in
    /// a few milliseconds).
    fn encode(&mut self, image: CFTypeRef, pts_us: u64, force: bool) -> Result<(Vec<u8>, bool)> {
        while self.rx.try_recv().is_ok() {}
        let props = if force {
            let keys = [unsafe { kVTEncodeFrameOptionKey_ForceKeyFrame }];
            let vals = [unsafe { kCFBooleanTrue }];
            Cf(unsafe {
                CFDictionaryCreate(
                    ptr::null(),
                    keys.as_ptr(),
                    vals.as_ptr(),
                    1,
                    &kCFTypeDictionaryKeyCallBacks,
                    &kCFTypeDictionaryValueCallBacks,
                )
            })
        } else {
            Cf(ptr::null())
        };
        let pts = CMTime {
            value: pts_us as i64,
            timescale: 1_000_000,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        };
        let dur = CMTime {
            value: 0,
            timescale: 0,
            flags: CMTimeFlags(0),
            epoch: 0,
        };
        let mut flags = 0u32;
        unsafe {
            status(
                "VTCompressionSessionEncodeFrame",
                VTCompressionSessionEncodeFrame(
                    self.session.0,
                    image,
                    pts,
                    dur,
                    props.0,
                    ptr::null_mut(),
                    &mut flags,
                ),
            )?;
        }
        self.rx
            .recv_timeout(Duration::from_millis(500))
            .map_err(|_| Error::Win32("VideoToolbox produced no frame"))
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe {
            let invalid = CMTime {
                value: 0,
                timescale: 0,
                flags: CMTimeFlags(0),
                epoch: 0,
            };
            VTCompressionSessionCompleteFrames(self.session.0, invalid);
            VTCompressionSessionInvalidate(self.session.0);
        }
    }
}

struct Capture {
    stream: Retained<SCStream>,
    config: Retained<SCStreamConfiguration>,
    _output: Retained<StreamOutput>,
    _queue: DispatchRetained<DispatchQueue>,
    shared: Arc<Shared>,
    fps: u32,
}

struct SendPtr<T>(T);
unsafe impl<T> Send for SendPtr<T> {}

fn wait_for<T>(rx: &Receiver<T>, what: &'static str) -> Result<T> {
    rx.recv_timeout(Duration::from_secs(5))
        .map_err(|_| Error::Win32(what))
}

fn pick_display() -> Result<Retained<SCDisplay>> {
    let (tx, rx) = mpsc::channel();
    let block = RcBlock::new(move |content: *mut SCShareableContent, err: *mut NSError| {
        let r = if content.is_null() || !err.is_null() {
            None
        } else {
            unsafe { Retained::retain(content) }
        };
        let _ = tx.send(SendPtr(r));
    });
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&block) };
    let content = wait_for(
        &rx,
        "ScreenCaptureKit shareable content (is Screen Recording allowed?)",
    )?
    .0
    .ok_or(Error::Win32(
        "ScreenCaptureKit shareable content (is Screen Recording allowed?)",
    ))?;
    let displays = unsafe { content.displays() };
    let main = unsafe { CGMainDisplayID() };
    let mut first = None;
    for d in displays.iter() {
        if unsafe { d.displayID() } == main {
            return Ok(d);
        }
        first.get_or_insert(d);
    }
    first.ok_or(Error::Win32("no display"))
}

impl Capture {
    fn new(display: &SCDisplay, size: (u32, u32), fps: u32) -> Result<Capture> {
        unsafe {
            let empty = objc2_foundation::NSArray::new();
            let filter = SCContentFilter::initWithDisplay_excludingWindows(
                SCContentFilter::alloc(),
                display,
                &empty,
            );
            let config = SCStreamConfiguration::new();
            config.setWidth(size.0 as usize);
            config.setHeight(size.1 as usize);
            config.setPixelFormat(K_420V);
            config.setShowsCursor(false);
            config.setQueueDepth(3);
            config.setScalesToFit(true);
            config.setMinimumFrameInterval(CMTime {
                value: 1,
                timescale: fps.clamp(1, 120) as i32,
                flags: CMTimeFlags::Valid,
                epoch: 0,
            });
            let stream = SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                &filter,
                &config,
                None,
            );
            let shared = Arc::new(Shared {
                slot: Mutex::new(None),
                cv: Condvar::new(),
            });
            let output = StreamOutput::new(shared.clone());
            let queue = DispatchQueue::new("keymate.remote.capture", None);
            stream
                .addStreamOutput_type_sampleHandlerQueue_error(
                    ProtocolObject::from_ref(&*output),
                    SCStreamOutputType::Screen,
                    Some(&queue),
                )
                .map_err(|_| Error::Win32("SCStream addStreamOutput"))?;
            let (tx, rx) = mpsc::channel();
            let done = RcBlock::new(move |err: *mut NSError| {
                let _ = tx.send(err.is_null());
            });
            stream.startCaptureWithCompletionHandler(Some(&done));
            if !wait_for(&rx, "SCStream start")? {
                return Err(Error::Win32("SCStream start"));
            }
            Ok(Capture {
                stream,
                config,
                _output: output,
                _queue: queue,
                shared,
                fps,
            })
        }
    }

    fn set_fps(&mut self, fps: u32) {
        if fps == self.fps {
            return;
        }
        self.fps = fps;
        unsafe {
            self.config.setMinimumFrameInterval(CMTime {
                value: 1,
                timescale: fps.clamp(1, 120) as i32,
                flags: CMTimeFlags::Valid,
                epoch: 0,
            });
            self.stream
                .updateConfiguration_completionHandler(&self.config, None);
        }
    }

    /// Waits for a new frame.
    fn next(&self, wait: Duration) -> Option<(Cf, Instant)> {
        let mut slot = self.shared.slot.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            slot = self
                .shared
                .cv
                .wait_timeout(slot, wait)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        slot.take()
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let (tx, rx) = mpsc::channel();
        let done = RcBlock::new(move |_err: *mut NSError| {
            let _ = tx.send(());
        });
        unsafe { self.stream.stopCaptureWithCompletionHandler(Some(&done)) };
        let _ = rx.recv_timeout(Duration::from_secs(2));
    }
}

pub(crate) struct MacBackend {
    display: Retained<SCDisplay>,
    native: (u32, u32),
    source: ScreenRect,
    out_size: (u32, u32),
    capture: Capture,
    enc: Encoder,
    last: Option<Cf>,
    start: Instant,
    started: bool,
}

impl MacBackend {
    pub(crate) fn new(cfg: &super::H264Config) -> Result<MacBackend> {
        let display = pick_display()?;
        let (native, source) = unsafe {
            let id = display.displayID();
            let mode = CGDisplayCopyDisplayMode(id);
            let native = if mode.is_null() {
                (display.width() as u32, display.height() as u32)
            } else {
                let n = (
                    CGDisplayModeGetPixelWidth(mode) as u32,
                    CGDisplayModeGetPixelHeight(mode) as u32,
                );
                CGDisplayModeRelease(mode);
                n
            };
            let frame = display.frame();
            let source = ScreenRect {
                x: frame.origin.x as i32,
                y: frame.origin.y as i32,
                width: frame.size.width as i32,
                height: frame.size.height as i32,
            };
            (native, source)
        };
        let out_size = fit_size(native, (cfg.width, cfg.height));
        let fps = cfg.fps.clamp(1, 120);
        let capture = Capture::new(&display, out_size, fps)?;
        let enc = Encoder::new(out_size, fps, cfg.bitrate_kbps)?;
        Ok(MacBackend {
            display,
            native,
            source,
            out_size,
            capture,
            enc,
            last: None,
            start: Instant::now(),
            started: false,
        })
    }

    fn rebuild(&mut self, size: (u32, u32), fps: u32, kbps: u32) -> Result<()> {
        self.last = None;
        // Stop the old stream before starting a new one on the same display.
        let display = self.display.clone();
        let old = std::mem::replace(&mut self.capture, Capture::new(&display, size, fps)?);
        drop(old);
        self.enc = Encoder::new(size, fps, kbps)?;
        self.out_size = size;
        Ok(())
    }
}

impl Backend for MacBackend {
    fn name(&self) -> String {
        format!(
            "ScreenCaptureKit + VideoToolbox ({})",
            if self.enc.hardware {
                "hardware"
            } else {
                "software"
            }
        )
    }

    fn source(&self) -> ScreenRect {
        self.source
    }

    fn poll(&mut self, ctl: &Control, wait: Duration) -> Result<Option<EncodedFrame>> {
        use std::sync::atomic::Ordering::Relaxed;
        let fps = ctl.fps.load(Relaxed).clamp(1, 120);
        let kbps = ctl.bitrate_kbps.load(Relaxed);
        let want = fit_size(
            self.native,
            (ctl.width.load(Relaxed), ctl.height.load(Relaxed)),
        );
        if want != self.out_size {
            self.rebuild(want, fps, kbps)?;
            ctl.idr.store(true, Relaxed);
        }
        self.capture.set_fps(fps);
        self.enc.set_bitrate(kbps);
        let t0 = Instant::now();
        let fresh = self.capture.next(wait);
        let (image, stamp, is_new) = match fresh {
            Some((img, at)) => {
                self.last = Some(Cf(unsafe { CFRetain(img.0) }));
                (img, at, true)
            }
            None => {
                // An idle screen produces no frames; a requested keyframe re-encodes the last one.
                if self.started && ctl.idr.load(Relaxed) {
                    match &self.last {
                        Some(l) => (Cf(unsafe { CFRetain(l.0) }), t0, false),
                        None => return Ok(None),
                    }
                } else {
                    return Ok(None);
                }
            }
        };
        let force = ctl.idr.swap(false, Relaxed) || !self.started;
        let capture_ms = if is_new {
            stamp.elapsed().as_secs_f32() * 1000.0
        } else {
            0.0
        };
        // when ScreenCaptureKit handed the picture over (the viewer measures glass-to-glass latency from it)
        let capture_unix_ms =
            crate::host::now_ms().saturating_sub(stamp.elapsed().as_millis() as u64);
        let e0 = Instant::now();
        let pts_us = self.start.elapsed().as_micros() as u64;
        let (data, key) = self.enc.encode(image.0, pts_us, force)?;
        self.started = true;
        Ok(Some(EncodedFrame {
            data,
            keyframe: key,
            width: self.out_size.0,
            height: self.out_size.1,
            pts_us,
            capture_ms,
            encode_ms: e0.elapsed().as_secs_f32() * 1000.0,
            wait_ms: 0.0,
            capture_unix_ms,
        }))
    }
}
