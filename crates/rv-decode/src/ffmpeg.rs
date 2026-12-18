//! Linux H.264 decoder backend that loads the system `libavcodec` at run time.

use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::ptr;

use libloading::Library;

use crate::backend::{BackendKind, DecoderInfo, VideoDecoder};
use crate::error::{DecodeError, DecodeErrorKind};
use crate::frame::{ColorSpec, Frame, Matrix, Range};

const LIBRARY_PAIRS: [(&str, &str, u32); 3] = [
    ("libavcodec.so.62", "libavutil.so.60", 62),
    ("libavcodec.so.61", "libavutil.so.59", 61),
    ("libavcodec.so.60", "libavutil.so.58", 60),
];

const AV_CODEC_ID_H264: c_int = 27;
const AV_PIX_FMT_YUV420P: c_int = 0;
const AV_PIX_FMT_YUVJ420P: c_int = 12;

/// `AVERROR(EAGAIN)` on Linux (`EAGAIN` is 11).
const AVERROR_EAGAIN: c_int = -11;

const fn mktag(a: u8, b: u8, c: u8, d: u8) -> u32 {
    (a as u32) | ((b as u32) << 8) | ((c as u32) << 16) | ((d as u32) << 24)
}

/// `AVERROR_EOF` from `libavutil/error.h`: `-MKTAG('E', 'O', 'F', ' ')`.
const AVERROR_EOF: c_int = -(mktag(b'E', b'O', b'F', b' ').cast_signed());

/// `AVERROR_INVALIDDATA` from `libavutil/error.h`: `-MKTAG('I', 'N', 'D', 'A')`.
const AVERROR_INVALIDDATA: c_int = -(mktag(b'I', b'N', b'D', b'A').cast_signed());

#[repr(C)]
struct AvCodec {
    _private: [u8; 0],
}

#[repr(C)]
struct AvCodecContext {
    _private: [u8; 0],
}

#[repr(C)]
struct AvDictionary {
    _private: [u8; 0],
}

#[repr(C)]
struct AvPacket {
    _private: [u8; 0],
}

#[repr(C)]
struct AvFrame {
    _private: [u8; 0],
}

/// Head fields of `AVFrame` from `libavutil/frame.h`.
///
/// Checked in the public FFmpeg headers of release/6.1 (libavcodec 60, libavutil 58),
/// release/7.1 (libavcodec 61, libavutil 59), and release/8.0 (libavcodec 62, libavutil 60).
/// All three releases keep the same field order, field types, and `AV_NUM_DATA_POINTERS == 8`.
#[repr(C)]
#[allow(dead_code)]
struct AvFrameHead {
    data: [*mut u8; 8],
    linesize: [c_int; 8],
    extended_data: *mut *mut u8,
    width: c_int,
    height: c_int,
    nb_samples: c_int,
    format: c_int,
}

/// Head fields of `AVPacket` from `libavcodec/packet.h`.
///
/// Checked in the public FFmpeg headers of release/6.1 (libavcodec 60),
/// release/7.1 (libavcodec 61), and release/8.0 (libavcodec 62).
/// All three releases keep the same field order and field types.
#[repr(C)]
#[allow(dead_code)]
struct AvPacketHead {
    buf: *mut c_void,
    pts: i64,
    dts: i64,
    data: *mut u8,
    size: c_int,
}

fn ff_err(kind: DecodeErrorKind, message: impl Into<String>) -> DecodeError {
    DecodeError::new(kind, message).with_backend(BackendKind::Libavcodec)
}

struct AvApi {
    avcodec_version: unsafe extern "C" fn() -> c_uint,
    avcodec_find_decoder: unsafe extern "C" fn(id: c_int) -> *const AvCodec,
    avcodec_alloc_context3: unsafe extern "C" fn(codec: *const AvCodec) -> *mut AvCodecContext,
    avcodec_open2: unsafe extern "C" fn(
        avctx: *mut AvCodecContext,
        codec: *const AvCodec,
        options: *mut *mut AvDictionary,
    ) -> c_int,
    avcodec_send_packet:
        unsafe extern "C" fn(avctx: *mut AvCodecContext, avpkt: *const AvPacket) -> c_int,
    avcodec_receive_frame:
        unsafe extern "C" fn(avctx: *mut AvCodecContext, frame: *mut AvFrame) -> c_int,
    avcodec_flush_buffers: unsafe extern "C" fn(avctx: *mut AvCodecContext),
    avcodec_free_context: unsafe extern "C" fn(avctx: *mut *mut AvCodecContext),
    av_packet_alloc: unsafe extern "C" fn() -> *mut AvPacket,
    av_new_packet: unsafe extern "C" fn(pkt: *mut AvPacket, size: c_int) -> c_int,
    av_packet_unref: unsafe extern "C" fn(pkt: *mut AvPacket),
    av_packet_free: unsafe extern "C" fn(pkt: *mut *mut AvPacket),
    av_frame_alloc: unsafe extern "C" fn() -> *mut AvFrame,
    av_frame_unref: unsafe extern "C" fn(frame: *mut AvFrame),
    av_frame_free: unsafe extern "C" fn(frame: *mut *mut AvFrame),
    av_dict_set: unsafe extern "C" fn(
        pm: *mut *mut AvDictionary,
        key: *const c_char,
        value: *const c_char,
        flags: c_int,
    ) -> c_int,
    av_dict_free: unsafe extern "C" fn(m: *mut *mut AvDictionary),
    av_strerror:
        unsafe extern "C" fn(errnum: c_int, errbuf: *mut c_char, errbuf_size: usize) -> c_int,
}

/// Load one function pointer symbol from a dynamic library.
///
/// # Safety
///
/// `T` must match the exact C ABI signature of the symbol in `lib`.
/// The caller must keep `lib` alive while it uses the pointer.
unsafe fn load_symbol<T: Copy>(lib: &Library, name: &'static [u8]) -> Result<T, DecodeError> {
    let label =
        CStr::from_bytes_with_nul(name).map_or("<invalid>", |s| s.to_str().unwrap_or("<non-utf8>"));
    // SAFETY: The caller ensures that `T` matches the C signature and that `lib` stays alive.
    let sym = unsafe { lib.get::<T>(name) }.map_err(|err| {
        ff_err(
            DecodeErrorKind::Unavailable,
            format!("Cannot load symbol {label}: {err}."),
        )
    })?;
    Ok(*sym)
}

impl AvApi {
    fn load(avcodec_lib: &Library, avutil_lib: &Library) -> Result<Self, DecodeError> {
        // SAFETY: `avcodec_version` matches the FFmpeg 60 to 62 C header; `FfmpegDecoder` owns `avcodec_lib`.
        let avcodec_version = unsafe { load_symbol(avcodec_lib, b"avcodec_version\0") }?;
        // SAFETY: `avcodec_find_decoder` matches the FFmpeg 60 to 62 C header; `FfmpegDecoder` owns `avcodec_lib`.
        let avcodec_find_decoder = unsafe { load_symbol(avcodec_lib, b"avcodec_find_decoder\0") }?;
        // SAFETY: `avcodec_alloc_context3` matches the FFmpeg 60 to 62 C header; `FfmpegDecoder` owns `avcodec_lib`.
        let avcodec_alloc_context3 =
            unsafe { load_symbol(avcodec_lib, b"avcodec_alloc_context3\0") }?;
        // SAFETY: `avcodec_open2` matches the FFmpeg 60 to 62 C header; `FfmpegDecoder` owns `avcodec_lib`.
        let avcodec_open2 = unsafe { load_symbol(avcodec_lib, b"avcodec_open2\0") }?;
        // SAFETY: `avcodec_send_packet` matches the FFmpeg 60 to 62 C header; `FfmpegDecoder` owns `avcodec_lib`.
        let avcodec_send_packet = unsafe { load_symbol(avcodec_lib, b"avcodec_send_packet\0") }?;
        // SAFETY: `avcodec_receive_frame` matches the FFmpeg 60 to 62 C header; `FfmpegDecoder` owns `avcodec_lib`.
        let avcodec_receive_frame =
            unsafe { load_symbol(avcodec_lib, b"avcodec_receive_frame\0") }?;
        // SAFETY: `avcodec_flush_buffers` matches the FFmpeg 60 to 62 C header; `FfmpegDecoder` owns `avcodec_lib`.
        let avcodec_flush_buffers =
            unsafe { load_symbol(avcodec_lib, b"avcodec_flush_buffers\0") }?;
        // SAFETY: `avcodec_free_context` matches the FFmpeg 60 to 62 C header; `FfmpegDecoder` owns `avcodec_lib`.
        let avcodec_free_context = unsafe { load_symbol(avcodec_lib, b"avcodec_free_context\0") }?;
        // SAFETY: `av_packet_alloc` matches the FFmpeg 60 to 62 C header; `FfmpegDecoder` owns `avcodec_lib`.
        let av_packet_alloc = unsafe { load_symbol(avcodec_lib, b"av_packet_alloc\0") }?;
        // SAFETY: `av_new_packet` matches the FFmpeg 60 to 62 C header; `FfmpegDecoder` owns `avcodec_lib`.
        let av_new_packet = unsafe { load_symbol(avcodec_lib, b"av_new_packet\0") }?;
        // SAFETY: `av_packet_unref` matches the FFmpeg 60 to 62 C header; `FfmpegDecoder` owns `avcodec_lib`.
        let av_packet_unref = unsafe { load_symbol(avcodec_lib, b"av_packet_unref\0") }?;
        // SAFETY: `av_packet_free` matches the FFmpeg 60 to 62 C header; `FfmpegDecoder` owns `avcodec_lib`.
        let av_packet_free = unsafe { load_symbol(avcodec_lib, b"av_packet_free\0") }?;
        // SAFETY: `av_frame_alloc` matches the FFmpeg 58 to 60 C header; `FfmpegDecoder` owns `avutil_lib`.
        let av_frame_alloc = unsafe { load_symbol(avutil_lib, b"av_frame_alloc\0") }?;
        // SAFETY: `av_frame_unref` matches the FFmpeg 58 to 60 C header; `FfmpegDecoder` owns `avutil_lib`.
        let av_frame_unref = unsafe { load_symbol(avutil_lib, b"av_frame_unref\0") }?;
        // SAFETY: `av_frame_free` matches the FFmpeg 58 to 60 C header; `FfmpegDecoder` owns `avutil_lib`.
        let av_frame_free = unsafe { load_symbol(avutil_lib, b"av_frame_free\0") }?;
        // SAFETY: `av_dict_set` matches the FFmpeg 58 to 60 C header; `FfmpegDecoder` owns `avutil_lib`.
        let av_dict_set = unsafe { load_symbol(avutil_lib, b"av_dict_set\0") }?;
        // SAFETY: `av_dict_free` matches the FFmpeg 58 to 60 C header; `FfmpegDecoder` owns `avutil_lib`.
        let av_dict_free = unsafe { load_symbol(avutil_lib, b"av_dict_free\0") }?;
        // SAFETY: `av_strerror` matches the FFmpeg 58 to 60 C header; `FfmpegDecoder` owns `avutil_lib`.
        let av_strerror = unsafe { load_symbol(avutil_lib, b"av_strerror\0") }?;

        Ok(Self {
            avcodec_version,
            avcodec_find_decoder,
            avcodec_alloc_context3,
            avcodec_open2,
            avcodec_send_packet,
            avcodec_receive_frame,
            avcodec_flush_buffers,
            avcodec_free_context,
            av_packet_alloc,
            av_new_packet,
            av_packet_unref,
            av_packet_free,
            av_frame_alloc,
            av_frame_unref,
            av_frame_free,
            av_dict_set,
            av_dict_free,
            av_strerror,
        })
    }

    fn strerror(&self, errnum: c_int) -> String {
        let mut buf = [0 as c_char; 256];
        // SAFETY: `buf` is a valid writable buffer of length `buf.len()`.
        let _ = unsafe { (self.av_strerror)(errnum, buf.as_mut_ptr(), buf.len()) };
        buf[buf.len() - 1] = 0;
        // SAFETY: `buf` has a null terminator at or before the last byte.
        let text = unsafe { CStr::from_ptr(buf.as_ptr()) };
        text.to_string_lossy().into_owned()
    }

    fn call_error(&self, kind: DecodeErrorKind, op: &str, code: c_int) -> DecodeError {
        ff_err(kind, format!("{op} failed: {}", self.strerror(code))).with_code(i64::from(code))
    }

    fn codec_error(&self, op: &str, code: c_int) -> DecodeError {
        let kind = if code == AVERROR_INVALIDDATA {
            DecodeErrorKind::InvalidData
        } else {
            DecodeErrorKind::Backend
        };
        self.call_error(kind, op, code)
    }
}

/// Guard that frees an `AVDictionary` when it leaves scope.
struct DictGuard<'a> {
    api: &'a AvApi,
    ptr: *mut AvDictionary,
}

impl<'a> DictGuard<'a> {
    fn new(api: &'a AvApi) -> Self {
        Self {
            api,
            ptr: ptr::null_mut(),
        }
    }

    fn set(&mut self, key: &CStr, value: &CStr) -> Result<(), DecodeError> {
        // SAFETY: `&mut self.ptr` is a valid dictionary pointer slot, and `key` and `value` are valid C strings.
        let ret = unsafe { (self.api.av_dict_set)(&mut self.ptr, key.as_ptr(), value.as_ptr(), 0) };
        if ret < 0 {
            return Err(self
                .api
                .call_error(DecodeErrorKind::Backend, "av_dict_set", ret));
        }
        Ok(())
    }
}

impl Drop for DictGuard<'_> {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            // SAFETY: `av_dict_set` allocated `self.ptr`, and this drop frees it once.
            unsafe { (self.api.av_dict_free)(&mut self.ptr) };
        }
    }
}

/// Host H.264 decoder that uses the system `libavcodec` and `libavutil`.
pub struct FfmpegDecoder {
    version: u32,
    ctx: *mut AvCodecContext,
    pkt: *mut AvPacket,
    frame: *mut AvFrame,
    api: AvApi,
    _avcodec_lib: Library,
    _avutil_lib: Library,
}

impl FfmpegDecoder {
    /// Open the system `libavcodec` H.264 decoder (versions 62, 61, or 60).
    ///
    /// # Errors
    ///
    /// Return [`DecodeErrorKind::Unavailable`] if no supported library pair loads, if the version
    /// major disagrees with the soname, or if `libavcodec` has no H.264 decoder. Return
    /// [`DecodeErrorKind::Backend`] if decoder setup fails.
    pub fn open() -> Result<Self, DecodeError> {
        let (avcodec_lib, avutil_lib, expected_major) = load_library_pair()?;
        let api = AvApi::load(&avcodec_lib, &avutil_lib)?;

        // SAFETY: `avcodec_version` takes no arguments and returns the packed library version.
        let version = unsafe { (api.avcodec_version)() };
        let actual_major = version >> 16;
        if actual_major != expected_major {
            return Err(ff_err(
                DecodeErrorKind::Unavailable,
                format!(
                    "libavcodec major version mismatch: soname expects {expected_major}, library reports {actual_major}."
                ),
            ));
        }

        // SAFETY: `avcodec_find_decoder` accepts any codec ID and returns null when absent.
        let codec = unsafe { (api.avcodec_find_decoder)(AV_CODEC_ID_H264) };
        if codec.is_null() {
            return Err(ff_err(
                DecodeErrorKind::Unavailable,
                format!("libavcodec has no H.264 decoder (codec ID {AV_CODEC_ID_H264})."),
            ));
        }

        let mut decoder = Self {
            version,
            ctx: ptr::null_mut(),
            pkt: ptr::null_mut(),
            frame: ptr::null_mut(),
            api,
            _avcodec_lib: avcodec_lib,
            _avutil_lib: avutil_lib,
        };

        // SAFETY: `codec` is a valid non-null pointer from `avcodec_find_decoder`.
        decoder.ctx = unsafe { (decoder.api.avcodec_alloc_context3)(codec) };
        if decoder.ctx.is_null() {
            return Err(ff_err(
                DecodeErrorKind::Backend,
                "avcodec_alloc_context3 returned null.",
            ));
        }

        let mut opts = DictGuard::new(&decoder.api);
        opts.set(c"flags", c"+low_delay")?;
        opts.set(c"thread_type", c"slice")?;
        opts.set(c"threads", c"4")?;

        // SAFETY: `decoder.ctx` and `codec` are valid non-null pointers, and `&mut opts.ptr` is a valid dictionary pointer slot.
        let open_ret = unsafe { (decoder.api.avcodec_open2)(decoder.ctx, codec, &mut opts.ptr) };
        drop(opts);
        if open_ret < 0 {
            return Err(decoder.api.call_error(
                DecodeErrorKind::Backend,
                "avcodec_open2",
                open_ret,
            ));
        }

        // SAFETY: `av_packet_alloc` takes no arguments and returns a new packet or null.
        decoder.pkt = unsafe { (decoder.api.av_packet_alloc)() };
        if decoder.pkt.is_null() {
            return Err(ff_err(
                DecodeErrorKind::Backend,
                "av_packet_alloc returned null.",
            ));
        }

        // SAFETY: `av_frame_alloc` takes no arguments and returns a new frame or null.
        decoder.frame = unsafe { (decoder.api.av_frame_alloc)() };
        if decoder.frame.is_null() {
            return Err(ff_err(
                DecodeErrorKind::Backend,
                "av_frame_alloc returned null.",
            ));
        }

        Ok(decoder)
    }

    fn drain_frames(&mut self, expect_eof: bool) -> Result<Vec<Frame>, DecodeError> {
        let mut frames = Vec::new();
        loop {
            // SAFETY: `self.ctx` is an open decoder context and `self.frame` is a valid `AVFrame`.
            let ret = unsafe { (self.api.avcodec_receive_frame)(self.ctx, self.frame) };
            if ret == 0 {
                let extracted = extract_frame(self.frame);
                // SAFETY: `avcodec_receive_frame` populated `self.frame` as a valid `AVFrame`.
                unsafe { (self.api.av_frame_unref)(self.frame) };
                frames.push(extracted?);
            } else if (!expect_eof && ret == AVERROR_EAGAIN) || (expect_eof && ret == AVERROR_EOF) {
                break;
            } else {
                return Err(self.api.codec_error("avcodec_receive_frame", ret));
            }
        }
        Ok(frames)
    }
}

impl VideoDecoder for FfmpegDecoder {
    fn info(&self) -> DecoderInfo {
        let major = self.version >> 16;
        let minor = (self.version >> 8) & 0xff;
        let micro = self.version & 0xff;
        let version = format!("{major}.{minor}.{micro}");
        DecoderInfo {
            backend: BackendKind::Libavcodec,
            name: format!("libavcodec {version}"),
            version: Some(version),
            hardware: Some(false),
        }
    }

    fn decode(&mut self, unit: &[u8]) -> Result<Vec<Frame>, DecodeError> {
        if unit.is_empty() {
            return Ok(Vec::new());
        }

        let size = c_int::try_from(unit.len())
            .map_err(|_| ff_err(DecodeErrorKind::Unsupported, "Access unit is too large."))?;

        // SAFETY: `self.pkt` is a valid `AVPacket` allocated by `av_packet_alloc`.
        let new_ret = unsafe { (self.api.av_new_packet)(self.pkt, size) };
        if new_ret < 0 {
            return Err(self
                .api
                .call_error(DecodeErrorKind::Backend, "av_new_packet", new_ret));
        }

        // SAFETY: `AvPacketHead` matches the head layout of `AVPacket` across libavcodec 60 to 62.
        let pkt_head = unsafe { &*(self.pkt.cast::<AvPacketHead>()) };
        if pkt_head.data.is_null() || pkt_head.size != size {
            // SAFETY: `self.pkt` owns the buffer allocated by `av_new_packet`.
            unsafe { (self.api.av_packet_unref)(self.pkt) };
            return Err(ff_err(
                DecodeErrorKind::Backend,
                "av_new_packet did not allocate the requested buffer size.",
            ));
        }

        // SAFETY: `pkt_head.data` points to a new writable buffer of `unit.len()` bytes that does not overlap `unit`.
        unsafe { ptr::copy_nonoverlapping(unit.as_ptr(), pkt_head.data, unit.len()) };

        // SAFETY: `self.ctx` is an open decoder context and `self.pkt` holds the packet bytes.
        let send_ret = unsafe { (self.api.avcodec_send_packet)(self.ctx, self.pkt) };
        // SAFETY: `self.pkt` is a valid `AVPacket` that owns a buffer reference.
        unsafe { (self.api.av_packet_unref)(self.pkt) };

        if send_ret < 0 {
            return Err(self.api.codec_error("avcodec_send_packet", send_ret));
        }

        self.drain_frames(false)
    }

    fn flush(&mut self) -> Result<Vec<Frame>, DecodeError> {
        // SAFETY: A null packet tells `avcodec_send_packet` to enter drain mode.
        let send_ret = unsafe { (self.api.avcodec_send_packet)(self.ctx, ptr::null()) };
        if send_ret < 0 && send_ret != AVERROR_EOF {
            return Err(self.api.codec_error("avcodec_send_packet(NULL)", send_ret));
        }

        self.drain_frames(true)
    }

    fn reset(&mut self) -> Result<(), DecodeError> {
        // SAFETY: `self.ctx` is an open decoder context.
        unsafe { (self.api.avcodec_flush_buffers)(self.ctx) };
        Ok(())
    }
}

impl Drop for FfmpegDecoder {
    fn drop(&mut self) {
        // `Drop::drop` runs before the fields drop, so `_avcodec_lib` and `_avutil_lib` stay loaded.
        if !self.frame.is_null() {
            // SAFETY: `av_frame_alloc` allocated `self.frame`, and this drop frees it once.
            unsafe { (self.api.av_frame_free)(&mut self.frame) };
        }
        if !self.pkt.is_null() {
            // SAFETY: `av_packet_alloc` allocated `self.pkt`, and this drop frees it once.
            unsafe { (self.api.av_packet_free)(&mut self.pkt) };
        }
        if !self.ctx.is_null() {
            // SAFETY: `avcodec_alloc_context3` allocated `self.ctx`, and this drop frees it once.
            unsafe { (self.api.avcodec_free_context)(&mut self.ctx) };
        }
    }
}

fn load_library_pair() -> Result<(Library, Library, u32), DecodeError> {
    let mut errors = Vec::new();
    for (codec_name, util_name, major) in LIBRARY_PAIRS {
        // SAFETY: `codec_name` is a known system shared library soname.
        let codec_res = unsafe { Library::new(codec_name) };
        let codec_lib = match codec_res {
            Ok(lib) => lib,
            Err(err) => {
                errors.push(format!("{codec_name}: {err}"));
                continue;
            }
        };

        // SAFETY: `util_name` is the paired system `libavutil` shared library soname.
        let util_res = unsafe { Library::new(util_name) };
        match util_res {
            Ok(util_lib) => return Ok((codec_lib, util_lib, major)),
            Err(err) => {
                errors.push(format!("{util_name} (for {codec_name}): {err}"));
            }
        }
    }

    Err(ff_err(
        DecodeErrorKind::Unavailable,
        format!(
            "Cannot load a supported libavcodec and libavutil pair: {}.",
            errors.join("; ")
        ),
    ))
}

fn extract_frame(frame: *const AvFrame) -> Result<Frame, DecodeError> {
    // SAFETY: `AvFrameHead` matches the head layout of `AVFrame` across libavutil 58 to 60,
    // and `frame` is a valid non-null frame from `avcodec_receive_frame`.
    let head = unsafe { &*(frame.cast::<AvFrameHead>()) };

    let range = match head.format {
        AV_PIX_FMT_YUV420P => Range::Limited,
        AV_PIX_FMT_YUVJ420P => Range::Full,
        other => {
            return Err(ff_err(
                DecodeErrorKind::Unsupported,
                format!("Unsupported pixel format: {other}."),
            ));
        }
    };

    let width = u32::try_from(head.width)
        .ok()
        .filter(|&w| w > 0)
        .ok_or_else(|| {
            ff_err(
                DecodeErrorKind::Unsupported,
                format!("Invalid frame width: {}.", head.width),
            )
        })?;
    let height = u32::try_from(head.height)
        .ok()
        .filter(|&h| h > 0)
        .ok_or_else(|| {
            ff_err(
                DecodeErrorKind::Unsupported,
                format!("Invalid frame height: {}.", head.height),
            )
        })?;

    let w_usize = usize::try_from(width)
        .map_err(|_| ff_err(DecodeErrorKind::Unsupported, "Frame width is too large."))?;
    let h_usize = usize::try_from(height)
        .map_err(|_| ff_err(DecodeErrorKind::Unsupported, "Frame height is too large."))?;
    let chroma_w = w_usize.div_ceil(2);
    let chroma_h = h_usize.div_ceil(2);

    // SAFETY: `avcodec_receive_frame` populated plane 0 for YUV 4:2:0 output.
    let y = unsafe { copy_plane(head.data[0], head.linesize[0], w_usize, h_usize, "Y") }?;
    // SAFETY: Plane 1 holds the U chroma plane of size `chroma_w` x `chroma_h`.
    let u = unsafe { copy_plane(head.data[1], head.linesize[1], chroma_w, chroma_h, "U") }?;
    // SAFETY: Plane 2 holds the V chroma plane of size `chroma_w` x `chroma_h`.
    let v = unsafe { copy_plane(head.data[2], head.linesize[2], chroma_w, chroma_h, "V") }?;

    Ok(Frame {
        width,
        height,
        y,
        u,
        v,
        color: ColorSpec {
            matrix: Matrix::Bt709,
            range,
        },
    })
}

/// Copy a strided 2D plane row by row into a packed vector.
///
/// # Safety
///
/// `plane_ptr` must be valid for `rows` rows, each with `row_bytes` readable bytes,
/// spaced by `linesize` bytes between adjacent rows.
unsafe fn copy_plane(
    plane_ptr: *const u8,
    linesize: c_int,
    row_bytes: usize,
    rows: usize,
    name: &str,
) -> Result<Vec<u8>, DecodeError> {
    if plane_ptr.is_null() {
        return Err(ff_err(
            DecodeErrorKind::Unsupported,
            format!("Plane {name} has a null data pointer."),
        ));
    }

    let abs_stride = usize::try_from(linesize.unsigned_abs()).map_err(|_| {
        ff_err(
            DecodeErrorKind::Unsupported,
            format!("Plane {name} stride is too large."),
        )
    })?;
    if abs_stride < row_bytes {
        return Err(ff_err(
            DecodeErrorKind::Unsupported,
            format!("Plane {name} linesize {linesize} is smaller than row width {row_bytes}."),
        ));
    }

    let stride = isize::try_from(linesize).map_err(|_| {
        ff_err(
            DecodeErrorKind::Unsupported,
            format!("Plane {name} stride is too large."),
        )
    })?;
    let total_bytes = row_bytes.checked_mul(rows).ok_or_else(|| {
        ff_err(
            DecodeErrorKind::Unsupported,
            format!("Plane {name} byte size overflow."),
        )
    })?;
    let mut out = Vec::with_capacity(total_bytes);

    for row in 0..rows {
        let row_isize = isize::try_from(row).map_err(|_| {
            ff_err(
                DecodeErrorKind::Unsupported,
                format!("Plane {name} row index is too large."),
            )
        })?;
        let offset = row_isize.checked_mul(stride).ok_or_else(|| {
            ff_err(
                DecodeErrorKind::Unsupported,
                format!("Plane {name} offset overflow."),
            )
        })?;
        // SAFETY: Caller guarantees each row `0..rows` is in bounds of the plane allocation.
        let row_ptr = unsafe { plane_ptr.offset(offset) };
        // SAFETY: Caller guarantees `row_ptr` holds at least `row_bytes` readable bytes.
        let src_row = unsafe { std::slice::from_raw_parts(row_ptr, row_bytes) };
        out.extend_from_slice(src_row);
    }

    Ok(out)
}
