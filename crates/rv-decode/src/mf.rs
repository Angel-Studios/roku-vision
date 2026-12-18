//! Windows H.264 decoder backend using the synchronous Media Foundation transform.

use core::mem::ManuallyDrop;
use core::ptr;
use core::slice;

use windows::Win32::Foundation::{E_NOTIMPL, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVLowLatencyMode, IMF2DBuffer, IMFActivate, IMFAttributes, IMFMediaBuffer,
    IMFMediaType, IMFSample, IMFTransform, MF_E_INVALIDSTREAMNUMBER, MF_E_NO_MORE_TYPES,
    MF_E_NOTACCEPTING, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
    MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_MINIMUM_DISPLAY_APERTURE,
    MF_MT_SUBTYPE, MF_VERSION, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
    MFMediaType_Video, MFSTARTUP_NOSOCKET, MFShutdown, MFStartup, MFT_CATEGORY_VIDEO_DECODER,
    MFT_ENUM_FLAG_LOCALMFT, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT,
    MFT_FRIENDLY_NAME_Attribute, MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_COMMAND_FLUSH,
    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_TYPE,
    MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO, MFTEnumEx,
    MFVideoFormat_H264, MFVideoFormat_NV12,
};
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::core::{Error as WinError, HRESULT, Interface};

use crate::backend::{BackendKind, DecoderInfo, VideoDecoder};
use crate::error::{DecodeError, DecodeErrorKind};
use crate::frame::{ColorSpec, Frame, Matrix, Range, nv12_to_i420};

const DEFAULT_DECODER_NAME: &str = "Media Foundation H.264 decoder";
const SAMPLE_DURATION_100NS: i64 = 333_333;
const MAX_STREAM_CHANGES: usize = 8;

const fn is_mft_transform_hr(code: HRESULT) -> bool {
    let raw = code.0.cast_unsigned();
    raw >= 0xC00D_6D60 && raw <= 0xC00D_6D7F
}

fn mf_err(kind: DecodeErrorKind, message: impl Into<String>, code: HRESULT) -> DecodeError {
    DecodeError::new(kind, message)
        .with_backend(BackendKind::MediaFoundation)
        .with_code(i64::from(code.0))
}

fn mf_plain(kind: DecodeErrorKind, message: impl Into<String>) -> DecodeError {
    DecodeError::new(kind, message).with_backend(BackendKind::MediaFoundation)
}

fn map_win_err(kind: DecodeErrorKind, op: &str, err: WinError) -> DecodeError {
    mf_err(kind, format!("{op} failed: {}", err.message()), err.code())
}

fn map_input_err(op: &str, err: WinError) -> DecodeError {
    let code = err.code();
    let kind = if code == MF_E_INVALIDSTREAMNUMBER || is_mft_transform_hr(code) {
        DecodeErrorKind::Backend
    } else {
        DecodeErrorKind::InvalidData
    };
    map_win_err(kind, op, err)
}

struct ComGuard;

impl Drop for ComGuard {
    fn drop(&mut self) {
        // SAFETY: `CoInitializeEx` returned `S_OK` or `S_FALSE` on this thread, and this drop runs once.
        unsafe { CoUninitialize() };
    }
}

struct MfGuard;

impl Drop for MfGuard {
    fn drop(&mut self) {
        // SAFETY: `MFStartup` succeeded in `MfDecoder::open`, and this drop runs once after the transform drops.
        let _ = unsafe { MFShutdown() };
    }
}

struct ActivateList {
    ptr: *mut Option<IMFActivate>,
    count: usize,
}

impl ActivateList {
    fn first(&self) -> Option<&IMFActivate> {
        if self.ptr.is_null() || self.count == 0 {
            return None;
        }
        // SAFETY: `MFTEnumEx` populated `self.count` initialized `Option<IMFActivate>` slots at `self.ptr`.
        let slot = unsafe { &*self.ptr };
        slot.as_ref()
    }
}

impl Drop for ActivateList {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            for idx in 0..self.count {
                // SAFETY: `idx` is strictly below `self.count`, within the `MFTEnumEx` allocation.
                let slot = unsafe { self.ptr.add(idx) };
                // SAFETY: Each slot is an initialized `Option<IMFActivate>` dropped once here.
                unsafe { ptr::drop_in_place(slot) };
            }
            // SAFETY: `MFTEnumEx` allocated `self.ptr` with `CoTaskMemAlloc`.
            unsafe { CoTaskMemFree(Some(self.ptr.cast())) };
        }
    }
}

struct Lock1DGuard<'a> {
    buffer: &'a IMFMediaBuffer,
}

impl Drop for Lock1DGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: `self.buffer` was locked by `IMFMediaBuffer::Lock` and unlocks once here.
        let _ = unsafe { self.buffer.Unlock() };
    }
}

struct Lock2DGuard<'a> {
    buffer: &'a IMF2DBuffer,
}

impl Drop for Lock2DGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: `self.buffer` was locked by `IMF2DBuffer::Lock2D` and unlocks once here.
        let _ = unsafe { self.buffer.Unlock2D() };
    }
}

struct OutputDataGuard {
    buf: MFT_OUTPUT_DATA_BUFFER,
}

impl OutputDataGuard {
    fn new(stream_id: u32, sample: Option<IMFSample>) -> Self {
        Self {
            buf: MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: stream_id,
                pSample: ManuallyDrop::new(sample),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            },
        }
    }
}

impl Drop for OutputDataGuard {
    fn drop(&mut self) {
        // SAFETY: `pSample` owns an initialized `Option<IMFSample>` that is dropped once here.
        unsafe { ManuallyDrop::drop(&mut self.buf.pSample) };
        // SAFETY: `pEvents` owns an initialized `Option<IMFCollection>` that is dropped once here.
        unsafe { ManuallyDrop::drop(&mut self.buf.pEvents) };
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct OutputInfo {
    buffer_width: u32,
    buffer_height: u32,
    visible_width: u32,
    visible_height: u32,
    default_stride: Option<i32>,
    provides_samples: bool,
    min_buffer_size: u32,
}

/// Host H.264 decoder backed by the synchronous Windows Media Foundation transform.
///
/// The COM apartment belongs to the thread that calls [`MfDecoder::open`].
pub struct MfDecoder {
    transform: Option<IMFTransform>,
    mf_guard: Option<MfGuard>,
    com_guard: Option<ComGuard>,
    name: String,
    input_stream: u32,
    output_stream: u32,
    output_info: OutputInfo,
    unit_count: u64,
}

impl Drop for MfDecoder {
    fn drop(&mut self) {
        // Release the transform first, then shut down Media Foundation, then COM.
        self.transform = None;
        self.mf_guard = None;
        self.com_guard = None;
    }
}

impl MfDecoder {
    /// Open the synchronous Media Foundation H.264 decoder on the current thread.
    ///
    /// # Errors
    ///
    /// Return [`DecodeErrorKind::Unavailable`] if COM or Media Foundation fails to start or if no
    /// H.264 decoder transform exists. Return [`DecodeErrorKind::Unsupported`] if no NV12 output
    /// type is available, or [`DecodeErrorKind::Backend`] if transform setup fails.
    pub fn open() -> Result<Self, DecodeError> {
        let com_guard = init_com()?;
        let mf_guard = init_mf()?;
        let (transform, name) = activate_h264_decoder()?;

        let (input_stream, output_stream) = query_stream_ids(&transform)?;
        enable_low_latency(&transform);
        configure_input_type(&transform, input_stream)?;
        let output_info = select_nv12_output(&transform, output_stream)?;

        send_message(&transform, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING)?;
        send_message(&transform, MFT_MESSAGE_NOTIFY_START_OF_STREAM)?;

        Ok(Self {
            transform: Some(transform),
            mf_guard: Some(mf_guard),
            com_guard,
            name,
            input_stream,
            output_stream,
            output_info,
            unit_count: 0,
        })
    }

    fn transform(&self) -> Result<&IMFTransform, DecodeError> {
        self.transform
            .as_ref()
            .ok_or_else(|| mf_plain(DecodeErrorKind::Closed, "The decoder transform is closed."))
    }

    fn drain_output(&mut self, frames: &mut Vec<Frame>) -> Result<(), DecodeError> {
        let mut stream_changes = 0usize;
        loop {
            let sample = if self.output_info.provides_samples {
                None
            } else {
                Some(alloc_output_sample(self.output_info.min_buffer_size)?)
            };
            let mut guard = OutputDataGuard::new(self.output_stream, sample);
            let mut status = 0u32;
            let transform = self.transform()?;

            // SAFETY: `transform` is an initialized MFT, and `guard.buf` holds a valid output slot.
            let res =
                unsafe { transform.ProcessOutput(0, slice::from_mut(&mut guard.buf), &mut status) };

            match res {
                Ok(()) => {
                    stream_changes = 0;
                    if let Some(out_sample) = guard.buf.pSample.as_ref() {
                        frames.push(extract_frame(out_sample, &self.output_info)?);
                    }
                }
                Err(err) if err.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
                Err(err) if err.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    stream_changes += 1;
                    if stream_changes > MAX_STREAM_CHANGES {
                        return Err(mf_plain(
                            DecodeErrorKind::Backend,
                            "Too many output stream format changes in one call.",
                        ));
                    }
                    let transform = self.transform()?;
                    self.output_info = select_nv12_output(transform, self.output_stream)?;
                }
                Err(err) => {
                    return Err(map_win_err(DecodeErrorKind::Backend, "ProcessOutput", err));
                }
            }
        }
        Ok(())
    }
}

impl VideoDecoder for MfDecoder {
    fn info(&self) -> DecoderInfo {
        DecoderInfo {
            backend: BackendKind::MediaFoundation,
            name: self.name.clone(),
            version: None,
            hardware: Some(false),
        }
    }

    fn decode(&mut self, unit: &[u8]) -> Result<Vec<Frame>, DecodeError> {
        if unit.is_empty() {
            return Ok(Vec::new());
        }

        let sample_time = i64::try_from(self.unit_count)
            .ok()
            .and_then(|count| count.checked_mul(SAMPLE_DURATION_100NS))
            .unwrap_or(0);
        self.unit_count = self.unit_count.wrapping_add(1);

        let sample = build_input_sample(unit, sample_time)?;
        let mut frames = Vec::new();
        let input_stream = self.input_stream;

        let first_res = {
            let transform = self.transform()?;
            // SAFETY: `transform` is an open MFT and `sample` is a valid `IMFSample`.
            unsafe { transform.ProcessInput(input_stream, &sample, 0) }
        };

        if let Err(err) = first_res {
            if err.code() == MF_E_NOTACCEPTING {
                self.drain_output(&mut frames)?;
                let transform = self.transform()?;
                // SAFETY: `transform` is an open MFT and `sample` is a valid `IMFSample`.
                unsafe { transform.ProcessInput(input_stream, &sample, 0) }
                    .map_err(|retry_err| map_input_err("ProcessInput", retry_err))?;
            } else {
                return Err(map_input_err("ProcessInput", err));
            }
        }

        self.drain_output(&mut frames)?;
        Ok(frames)
    }

    fn flush(&mut self) -> Result<Vec<Frame>, DecodeError> {
        let transform = self.transform()?;
        send_message(transform, MFT_MESSAGE_COMMAND_DRAIN)?;
        let mut frames = Vec::new();
        self.drain_output(&mut frames)?;
        Ok(frames)
    }

    fn reset(&mut self) -> Result<(), DecodeError> {
        let transform = self.transform()?;
        send_message(transform, MFT_MESSAGE_COMMAND_FLUSH)
    }
}

fn init_com() -> Result<Option<ComGuard>, DecodeError> {
    // SAFETY: `CoInitializeEx` initializes COM for the current thread in multithreaded mode.
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if hr == S_OK || hr == S_FALSE {
        Ok(Some(ComGuard))
    } else if hr == RPC_E_CHANGED_MODE {
        Ok(None)
    } else {
        Err(mf_err(
            DecodeErrorKind::Unavailable,
            "CoInitializeEx failed.",
            hr,
        ))
    }
}

fn init_mf() -> Result<MfGuard, DecodeError> {
    // SAFETY: `MFStartup` initializes Media Foundation for the current process.
    unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }
        .map_err(|err| map_win_err(DecodeErrorKind::Unavailable, "MFStartup", err))?;
    Ok(MfGuard)
}

fn activate_h264_decoder() -> Result<(IMFTransform, String), DecodeError> {
    let input_type = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_H264,
    };
    let output_type = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_NV12,
    };
    let flags = MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER;

    let mut raw_ptr: *mut Option<IMFActivate> = ptr::null_mut();
    let mut count = 0u32;

    // SAFETY: `input_type`, `output_type`, `raw_ptr`, and `count` point to valid stack values.
    unsafe {
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_DECODER,
            flags,
            Some(&input_type),
            Some(&output_type),
            &mut raw_ptr,
            &mut count,
        )
    }
    .map_err(|err| map_win_err(DecodeErrorKind::Unavailable, "MFTEnumEx", err))?;

    let list = ActivateList {
        ptr: raw_ptr,
        count: count as usize,
    };
    let activate = list.first().ok_or_else(|| {
        mf_plain(
            DecodeErrorKind::Unavailable,
            "No synchronous Media Foundation H.264 decoder is installed.",
        )
    })?;

    let name = read_friendly_name(activate).unwrap_or_else(|| DEFAULT_DECODER_NAME.to_owned());
    // SAFETY: `activate` is a valid `IMFActivate` returned by `MFTEnumEx`.
    let transform: IMFTransform = unsafe { activate.ActivateObject() }
        .map_err(|err| map_win_err(DecodeErrorKind::Unavailable, "ActivateObject", err))?;
    Ok((transform, name))
}

fn read_friendly_name(activate: &IMFActivate) -> Option<String> {
    let attrs: IMFAttributes = activate.cast().ok()?;
    // SAFETY: `attrs` is a valid `IMFAttributes` interface on the activation object.
    let len = unsafe { attrs.GetStringLength(&MFT_FRIENDLY_NAME_Attribute) }.ok()? as usize;
    let mut buf = vec![0u16; len + 1];
    // SAFETY: `buf` has space for `len` UTF-16 code units plus the terminating NUL.
    unsafe { attrs.GetString(&MFT_FRIENDLY_NAME_Attribute, &mut buf, None) }.ok()?;
    while buf.last() == Some(&0) {
        buf.pop();
    }
    if buf.is_empty() {
        return None;
    }
    Some(String::from_utf16_lossy(&buf))
}

fn query_stream_ids(transform: &IMFTransform) -> Result<(u32, u32), DecodeError> {
    let mut in_ids = [0u32; 1];
    let mut out_ids = [0u32; 1];
    // SAFETY: `transform` is a valid MFT and both slices have length 1.
    match unsafe { transform.GetStreamIDs(&mut in_ids, &mut out_ids) } {
        Ok(()) => Ok((in_ids[0], out_ids[0])),
        Err(err) if err.code() == E_NOTIMPL => Ok((0, 0)),
        Err(err) => Err(map_win_err(DecodeErrorKind::Backend, "GetStreamIDs", err)),
    }
}

fn enable_low_latency(transform: &IMFTransform) {
    // SAFETY: `transform` is a valid MFT; `GetAttributes` failure is ignored.
    let Ok(attrs) = (unsafe { transform.GetAttributes() }) else {
        return;
    };
    // SAFETY: `attrs` is a valid `IMFAttributes` interface.
    let _ = unsafe { attrs.SetUINT32(&CODECAPI_AVLowLatencyMode, 1) };
}

fn configure_input_type(transform: &IMFTransform, stream_id: u32) -> Result<(), DecodeError> {
    // SAFETY: Media Foundation is initialized on this process.
    let mt = unsafe { MFCreateMediaType() }
        .map_err(|err| map_win_err(DecodeErrorKind::Backend, "MFCreateMediaType", err))?;
    // SAFETY: `mt` is a valid `IMFMediaType`.
    unsafe { mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video) }
        .map_err(|err| map_win_err(DecodeErrorKind::Backend, "SetGUID(major)", err))?;
    // SAFETY: `mt` is a valid `IMFMediaType`.
    unsafe { mt.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264) }
        .map_err(|err| map_win_err(DecodeErrorKind::Backend, "SetGUID(subtype)", err))?;
    // SAFETY: `transform` is a valid MFT and `mt` is a configured H.264 input type.
    unsafe { transform.SetInputType(stream_id, &mt, 0) }
        .map_err(|err| map_win_err(DecodeErrorKind::Backend, "SetInputType", err))
}

fn select_nv12_output(transform: &IMFTransform, stream_id: u32) -> Result<OutputInfo, DecodeError> {
    let mut index = 0u32;
    loop {
        // SAFETY: `transform` is a valid MFT with an assigned input type.
        let mt = match unsafe { transform.GetOutputAvailableType(stream_id, index) } {
            Ok(mt) => mt,
            Err(err) if err.code() == MF_E_NO_MORE_TYPES => {
                return Err(mf_plain(
                    DecodeErrorKind::Unsupported,
                    "No NV12 output media type is available.",
                ));
            }
            Err(err) => {
                return Err(map_win_err(
                    DecodeErrorKind::Backend,
                    "GetOutputAvailableType",
                    err,
                ));
            }
        };
        index = index.wrapping_add(1);

        // SAFETY: `mt` is a valid `IMFMediaType` from `GetOutputAvailableType`.
        let subtype = unsafe { mt.GetGUID(&MF_MT_SUBTYPE) };
        if subtype.ok() != Some(MFVideoFormat_NV12) {
            continue;
        }

        // SAFETY: `transform` is a valid MFT and `mt` is an NV12 output type.
        unsafe { transform.SetOutputType(stream_id, &mt, 0) }
            .map_err(|err| map_win_err(DecodeErrorKind::Backend, "SetOutputType", err))?;

        // SAFETY: `transform` now has a current output type on `stream_id`.
        let current = unsafe { transform.GetOutputCurrentType(stream_id) }.unwrap_or(mt);
        return read_output_info(transform, stream_id, &current);
    }
}

fn read_output_info(
    transform: &IMFTransform,
    stream_id: u32,
    mt: &IMFMediaType,
) -> Result<OutputInfo, DecodeError> {
    // SAFETY: `mt` is a valid `IMFMediaType`.
    let packed_size = unsafe { mt.GetUINT64(&MF_MT_FRAME_SIZE) }.unwrap_or(0);
    let buffer_width = (packed_size >> 32) as u32;
    let buffer_height = packed_size as u32;

    let mut visible_width = buffer_width;
    let mut visible_height = buffer_height;
    let mut area_blob = [0u8; 16];
    // SAFETY: `area_blob` is a 16-byte writable buffer matching the `MFVideoArea` layout.
    if unsafe { mt.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut area_blob, None) }.is_ok() {
        let cx = i32::from_le_bytes([area_blob[8], area_blob[9], area_blob[10], area_blob[11]]);
        let cy = i32::from_le_bytes([area_blob[12], area_blob[13], area_blob[14], area_blob[15]]);
        if let (Ok(w), Ok(h)) = (u32::try_from(cx), u32::try_from(cy))
            && w > 0
            && h > 0
            && (buffer_width == 0 || w <= buffer_width)
            && (buffer_height == 0 || h <= buffer_height)
        {
            visible_width = w;
            visible_height = h;
        }
    }

    // SAFETY: `mt` is a valid `IMFMediaType`.
    let default_stride = unsafe { mt.GetUINT32(&MF_MT_DEFAULT_STRIDE) }
        .ok()
        .map(u32::cast_signed);

    // SAFETY: `transform` is a valid MFT with a selected output type.
    let stream_info = unsafe { transform.GetOutputStreamInfo(stream_id) }
        .map_err(|err| map_win_err(DecodeErrorKind::Backend, "GetOutputStreamInfo", err))?;
    let provides_samples =
        (stream_info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0.cast_unsigned()) != 0;

    Ok(OutputInfo {
        buffer_width,
        buffer_height,
        visible_width,
        visible_height,
        default_stride,
        provides_samples,
        min_buffer_size: stream_info.cbSize,
    })
}

fn send_message(transform: &IMFTransform, message: MFT_MESSAGE_TYPE) -> Result<(), DecodeError> {
    // SAFETY: `transform` is a valid MFT.
    unsafe { transform.ProcessMessage(message, 0) }
        .map_err(|err| map_win_err(DecodeErrorKind::Backend, "ProcessMessage", err))
}

fn build_input_sample(unit: &[u8], sample_time: i64) -> Result<IMFSample, DecodeError> {
    let len = u32::try_from(unit.len())
        .map_err(|_| mf_plain(DecodeErrorKind::Unsupported, "Access unit is too large."))?;
    // SAFETY: Media Foundation is initialized on this process.
    let buffer = unsafe { MFCreateMemoryBuffer(len) }
        .map_err(|err| map_win_err(DecodeErrorKind::Backend, "MFCreateMemoryBuffer", err))?;

    let mut dst: *mut u8 = ptr::null_mut();
    let mut max_len = 0u32;
    // SAFETY: `buffer` is a valid `IMFMediaBuffer` and `dst`/`max_len` are valid out-pointers.
    unsafe { buffer.Lock(&mut dst, Some(&mut max_len), None) }
        .map_err(|err| map_win_err(DecodeErrorKind::Backend, "IMFMediaBuffer::Lock", err))?;
    let _lock = Lock1DGuard { buffer: &buffer };

    if dst.is_null() || max_len < len {
        return Err(mf_plain(
            DecodeErrorKind::Backend,
            "MFCreateMemoryBuffer returned an undersized buffer.",
        ));
    }
    // SAFETY: `dst` is writable for `unit.len()` bytes and does not overlap `unit`.
    unsafe { ptr::copy_nonoverlapping(unit.as_ptr(), dst, unit.len()) };
    drop(_lock);

    // SAFETY: `buffer` is unlocked and `len` is at most its allocated capacity.
    unsafe { buffer.SetCurrentLength(len) }
        .map_err(|err| map_win_err(DecodeErrorKind::Backend, "SetCurrentLength", err))?;

    // SAFETY: Media Foundation is initialized on this process.
    let sample = unsafe { MFCreateSample() }
        .map_err(|err| map_win_err(DecodeErrorKind::Backend, "MFCreateSample", err))?;
    // SAFETY: `sample` and `buffer` are valid COM interfaces.
    unsafe { sample.AddBuffer(&buffer) }
        .map_err(|err| map_win_err(DecodeErrorKind::Backend, "AddBuffer", err))?;
    // SAFETY: `sample` is a valid `IMFSample`.
    unsafe { sample.SetSampleTime(sample_time) }
        .map_err(|err| map_win_err(DecodeErrorKind::Backend, "SetSampleTime", err))?;
    // SAFETY: `sample` is a valid `IMFSample`.
    unsafe { sample.SetSampleDuration(SAMPLE_DURATION_100NS) }
        .map_err(|err| map_win_err(DecodeErrorKind::Backend, "SetSampleDuration", err))?;
    Ok(sample)
}

fn alloc_output_sample(min_size: u32) -> Result<IMFSample, DecodeError> {
    let size = min_size.max(1);
    // SAFETY: Media Foundation is initialized on this process.
    let buffer = unsafe { MFCreateMemoryBuffer(size) }
        .map_err(|err| map_win_err(DecodeErrorKind::Backend, "MFCreateMemoryBuffer", err))?;
    // SAFETY: Media Foundation is initialized on this process.
    let sample = unsafe { MFCreateSample() }
        .map_err(|err| map_win_err(DecodeErrorKind::Backend, "MFCreateSample", err))?;
    // SAFETY: `sample` and `buffer` are valid COM interfaces.
    unsafe { sample.AddBuffer(&buffer) }
        .map_err(|err| map_win_err(DecodeErrorKind::Backend, "AddBuffer", err))?;
    Ok(sample)
}

fn extract_frame(sample: &IMFSample, info: &OutputInfo) -> Result<Frame, DecodeError> {
    if info.buffer_width == 0
        || info.buffer_height == 0
        || info.visible_width == 0
        || info.visible_height == 0
    {
        return Err(mf_plain(
            DecodeErrorKind::Unsupported,
            "Output frame size is not set.",
        ));
    }

    // SAFETY: `sample` is a valid decoded `IMFSample` from `ProcessOutput`.
    let media_buf = unsafe { sample.ConvertToContiguousBuffer() }
        .map_err(|err| map_win_err(DecodeErrorKind::Backend, "ConvertToContiguousBuffer", err))?;

    let buf_h = info.buffer_height as usize;
    let chroma_h = buf_h.div_ceil(2);
    let vis_w = info.visible_width as usize;
    let vis_h = info.visible_height as usize;
    let color = ColorSpec {
        matrix: Matrix::Bt709,
        range: Range::Limited,
    };

    if let Ok(buf2d) = media_buf.cast::<IMF2DBuffer>() {
        let mut scanline0: *mut u8 = ptr::null_mut();
        let mut pitch = 0i32;
        // SAFETY: `buf2d` is a valid `IMF2DBuffer` and `scanline0`/`pitch` are valid out-pointers.
        unsafe { buf2d.Lock2D(&mut scanline0, &mut pitch) }
            .map_err(|err| map_win_err(DecodeErrorKind::Backend, "IMF2DBuffer::Lock2D", err))?;
        let _lock = Lock2DGuard { buffer: &buf2d };

        let stride = usize::try_from(pitch).map_err(|_| {
            mf_plain(
                DecodeErrorKind::Unsupported,
                format!("Unsupported negative NV12 pitch: {pitch}."),
            )
        })?;
        if scanline0.is_null() {
            return Err(mf_plain(
                DecodeErrorKind::Unsupported,
                "Locked 2D buffer returned a null pointer.",
            ));
        }
        let y_bytes = stride
            .checked_mul(buf_h)
            .ok_or_else(|| mf_plain(DecodeErrorKind::Unsupported, "NV12 Y plane size overflow."))?;
        let uv_bytes = stride.checked_mul(chroma_h).ok_or_else(|| {
            mf_plain(DecodeErrorKind::Unsupported, "NV12 UV plane size overflow.")
        })?;
        // SAFETY: `Lock2D` exposes a readable NV12 Y plane of `stride * buf_h` bytes at `scanline0`.
        let y_slice = unsafe { slice::from_raw_parts(scanline0, y_bytes) };
        // SAFETY: In NV12, the UV plane immediately follows `buf_h` rows of `stride` bytes.
        let uv_ptr = unsafe { scanline0.add(y_bytes) };
        // SAFETY: `Lock2D` exposes a readable NV12 UV plane of `stride * chroma_h` bytes at `uv_ptr`.
        let uv_slice = unsafe { slice::from_raw_parts(uv_ptr, uv_bytes) };

        nv12_to_i420(y_slice, stride, uv_slice, stride, vis_w, vis_h, color)
            .map_err(|err| err.with_backend(BackendKind::MediaFoundation))
    } else {
        let mut raw: *mut u8 = ptr::null_mut();
        let mut cur_len = 0u32;
        // SAFETY: `media_buf` is a valid `IMFMediaBuffer` and `raw`/`cur_len` are valid out-pointers.
        unsafe { media_buf.Lock(&mut raw, None, Some(&mut cur_len)) }
            .map_err(|err| map_win_err(DecodeErrorKind::Backend, "IMFMediaBuffer::Lock", err))?;
        let _lock = Lock1DGuard { buffer: &media_buf };

        let default_stride = info
            .default_stride
            .unwrap_or_else(|| info.buffer_width.cast_signed());
        let stride = usize::try_from(default_stride).map_err(|_| {
            mf_plain(
                DecodeErrorKind::Unsupported,
                format!("Unsupported negative NV12 stride: {default_stride}."),
            )
        })?;
        if raw.is_null() {
            return Err(mf_plain(
                DecodeErrorKind::Unsupported,
                "Locked media buffer returned a null pointer.",
            ));
        }
        let total = cur_len as usize;
        // SAFETY: `Lock` exposes `total` readable bytes starting at `raw`.
        let all = unsafe { slice::from_raw_parts(raw, total) };
        let uv_offset = stride
            .checked_mul(buf_h)
            .ok_or_else(|| mf_plain(DecodeErrorKind::Unsupported, "NV12 Y plane size overflow."))?;
        if uv_offset > all.len() {
            return Err(mf_plain(
                DecodeErrorKind::Unsupported,
                "Locked NV12 buffer is shorter than the Y plane.",
            ));
        }
        let (y_slice, uv_slice) = all.split_at(uv_offset);
        nv12_to_i420(y_slice, stride, uv_slice, stride, vis_w, vis_h, color)
            .map_err(|err| err.with_backend(BackendKind::MediaFoundation))
    }
}
