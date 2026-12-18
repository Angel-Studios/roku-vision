//! The macOS H.264 decoder backend that uses VideoToolbox.

use std::ffi::{c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::{self, NonNull};
use std::sync::Mutex;

use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFRetained, CFType};
use objc2_core_media::{
    CMBlockBuffer, CMFormatDescription, CMSampleBuffer, CMTime, CMVideoFormatDescription,
    CMVideoFormatDescriptionCreateFromH264ParameterSets, kCMBlockBufferAssureMemoryNowFlag,
    kCMVideoCodecType_H264,
};
use objc2_core_video::{
    CVImageBuffer, CVPixelBuffer, CVPixelBufferGetBaseAddressOfPlane,
    CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferGetHeight, CVPixelBufferGetHeightOfPlane,
    CVPixelBufferGetPixelFormatType, CVPixelBufferGetPlaneCount, CVPixelBufferGetWidth,
    CVPixelBufferGetWidthOfPlane, CVPixelBufferIsPlanar, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress, kCVPixelBufferPixelFormatTypeKey,
    kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
    kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, kCVReturnSuccess,
};
use objc2_video_toolbox::{
    VTDecodeFrameFlags, VTDecodeInfoFlags, VTDecompressionOutputCallbackRecord,
    VTDecompressionSession, VTIsHardwareDecodeSupported, VTSessionCopyProperty,
    VTSessionSetProperty, kVTDecompressionPropertyKey_RealTime,
    kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder, kVTPropertyNotSupportedErr,
    kVTVideoDecoderBadDataErr, kVTVideoDecoderMalfunctionErr,
};

use crate::annexb;
use crate::backend::{BackendKind, DecoderInfo, VideoDecoder};
use crate::error::{DecodeError, DecodeErrorKind};
use crate::frame::{ColorSpec, Frame, Matrix, Range, nv12_to_i420};

type CallbackQueue = Mutex<Vec<Result<Frame, DecodeError>>>;

const NO_ERR: i32 = 0;

fn vt_err(kind: DecodeErrorKind, message: impl Into<String>) -> DecodeError {
    DecodeError::new(kind, message).with_backend(BackendKind::VideoToolbox)
}

fn vt_status_err(kind: DecodeErrorKind, message: impl Into<String>, status: i32) -> DecodeError {
    vt_err(kind, message).with_code(i64::from(status))
}

fn decode_status_err(operation: &str, status: i32) -> DecodeError {
    let kind = if status == kVTVideoDecoderBadDataErr || status == kVTVideoDecoderMalfunctionErr {
        DecodeErrorKind::InvalidData
    } else {
        DecodeErrorKind::Backend
    };
    vt_status_err(kind, format!("{operation} failed."), status)
}

struct ActiveSession {
    session: CFRetained<VTDecompressionSession>,
    format_desc: CFRetained<CMVideoFormatDescription>,
    sps: Vec<u8>,
    pps: Vec<u8>,
}

/// Host H.264 decoder that uses VideoToolbox on macOS.
pub struct VtDecoder {
    active: Option<ActiveSession>,
    /// Hardware state from the last active session, if one existed.
    last_hardware: Option<Option<bool>>,
    /// Heap queue from `Box::into_raw`.
    /// A raw pointer avoids alias invalidation when the caller moves `VtDecoder`.
    queue: NonNull<CallbackQueue>,
}

impl VtDecoder {
    /// Make a new decoder with no session yet.
    ///
    /// The decoder makes a `VTDecompressionSession` at the first unit with SPS and PPS.
    #[must_use]
    pub fn new() -> Self {
        let raw_queue = Box::into_raw(Box::new(Mutex::new(Vec::new())));
        // SAFETY: `Box::into_raw` gives a non-null, aligned pointer to a valid `CallbackQueue`.
        // `Drop` frees this pointer after it invalidates and drops the active session.
        let queue = unsafe { NonNull::new_unchecked(raw_queue) };
        Self {
            active: None,
            last_hardware: None,
            queue,
        }
    }

    fn ensure_session(&mut self, sps: &[u8], pps: &[u8]) -> Result<(), DecodeError> {
        if let Some(active) = &mut self.active {
            if active.sps == sps && active.pps == pps {
                return Ok(());
            }

            let new_desc = create_format_description(sps, pps)?;
            // SAFETY: `active.session` and `new_desc` are valid CoreFoundation objects.
            let accepted = unsafe { active.session.can_accept_format_description(&new_desc) };
            if accepted {
                active.format_desc = new_desc;
                active.sps = sps.to_vec();
                active.pps = pps.to_vec();
                return Ok(());
            }

            let new_session = create_session(&new_desc, self.queue)?;
            // SAFETY: `active.session` is a valid session that this struct owns.
            unsafe { active.session.invalidate() };
            *active = ActiveSession {
                session: new_session,
                format_desc: new_desc,
                sps: sps.to_vec(),
                pps: pps.to_vec(),
            };
            return Ok(());
        }

        let format_desc = create_format_description(sps, pps)?;
        let session = create_session(&format_desc, self.queue)?;
        self.active = Some(ActiveSession {
            session,
            format_desc,
            sps: sps.to_vec(),
            pps: pps.to_vec(),
        });
        Ok(())
    }

    fn take_results(&self) -> Result<Vec<Frame>, DecodeError> {
        // SAFETY: `self.queue` stays valid for the full lifetime of `self`.
        // The mutex synchronizes access with `output_callback`.
        let queue = unsafe { self.queue.as_ref() };
        let mut guard = queue.lock().map_err(|_| {
            vt_err(
                DecodeErrorKind::Backend,
                "The VideoToolbox output queue mutex is poisoned.",
            )
        })?;
        let items = std::mem::take(&mut *guard);
        drop(guard);
        items.into_iter().collect()
    }

    fn clear_results(&self) {
        // SAFETY: `self.queue` stays valid for the full lifetime of `self`.
        // The mutex synchronizes access with `output_callback`.
        let queue = unsafe { self.queue.as_ref() };
        let mut guard = match queue.lock() {
            Ok(guard) => guard,
            Err(poisoned) => {
                queue.clear_poison();
                poisoned.into_inner()
            }
        };
        guard.clear();
    }
}

impl Default for VtDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl VideoDecoder for VtDecoder {
    fn info(&self) -> DecoderInfo {
        let hardware = if let Some(active) = &self.active {
            query_session_hardware(&active.session)
        } else if let Some(last) = self.last_hardware {
            last
        } else {
            Some(is_hardware_decode_supported())
        };

        DecoderInfo {
            backend: BackendKind::VideoToolbox,
            name: "VideoToolbox".to_owned(),
            version: None,
            hardware,
        }
    }

    fn decode(&mut self, unit: &[u8]) -> Result<Vec<Frame>, DecodeError> {
        if let Some((sps, pps)) = annexb::parameter_sets(unit) {
            self.ensure_session(sps, pps)?;
        }

        let Some(active) = &self.active else {
            return Ok(Vec::new());
        };

        let avcc = annexb::to_avcc(unit, true);
        if avcc.is_empty() {
            return Ok(Vec::new());
        }

        let block_buffer = create_block_buffer(&avcc)?;
        let sample_buffer = create_sample_buffer(&block_buffer, &active.format_desc, avcc.len())?;

        // SAFETY: `active.session` and `sample_buffer` are valid objects.
        // Empty decode flags request a synchronous decode.
        let decode_status = unsafe {
            active.session.decode_frame(
                &sample_buffer,
                VTDecodeFrameFlags::empty(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        if decode_status != NO_ERR {
            self.clear_results();
            return Err(decode_status_err(
                "VTDecompressionSessionDecodeFrame",
                decode_status,
            ));
        }

        // SAFETY: `active.session` is a valid session that this struct owns.
        let wait_status = unsafe { active.session.wait_for_asynchronous_frames() };
        if wait_status != NO_ERR {
            self.clear_results();
            return Err(decode_status_err(
                "VTDecompressionSessionWaitForAsynchronousFrames",
                wait_status,
            ));
        }

        self.take_results()
    }

    fn flush(&mut self) -> Result<Vec<Frame>, DecodeError> {
        let Some(active) = &self.active else {
            return self.take_results();
        };

        // SAFETY: `active.session` is a valid session that this struct owns.
        let finish_status = unsafe { active.session.finish_delayed_frames() };
        if finish_status != NO_ERR {
            self.clear_results();
            return Err(decode_status_err(
                "VTDecompressionSessionFinishDelayedFrames",
                finish_status,
            ));
        }

        // SAFETY: `active.session` is a valid session that this struct owns.
        let wait_status = unsafe { active.session.wait_for_asynchronous_frames() };
        if wait_status != NO_ERR {
            self.clear_results();
            return Err(decode_status_err(
                "VTDecompressionSessionWaitForAsynchronousFrames",
                wait_status,
            ));
        }

        self.take_results()
    }

    fn reset(&mut self) -> Result<(), DecodeError> {
        if let Some(active) = self.active.take() {
            self.last_hardware = Some(query_session_hardware(&active.session));
            // SAFETY: `active.session` is a valid session that this struct owns.
            // Invalidate finishes teardown before we drop the session.
            unsafe { active.session.invalidate() };
            drop(active);
        }
        self.clear_results();
        Ok(())
    }
}

impl Drop for VtDecoder {
    fn drop(&mut self) {
        if let Some(active) = self.active.take() {
            // SAFETY: `active.session` is a valid session.
            // Invalidate finishes teardown before we release the queue.
            unsafe { active.session.invalidate() };
            drop(active);
        }
        // SAFETY: `VtDecoder::new` created `self.queue` with `Box::into_raw`.
        // No session stays alive to call `output_callback` with this pointer.
        let queue = unsafe { Box::from_raw(self.queue.as_ptr()) };
        drop(queue);
    }
}

fn is_hardware_decode_supported() -> bool {
    // SAFETY: `kCMVideoCodecType_H264` is a valid CoreMedia codec type constant.
    unsafe { VTIsHardwareDecodeSupported(kCMVideoCodecType_H264) }
}

fn query_session_hardware(session: &VTDecompressionSession) -> Option<bool> {
    // SAFETY: `kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder` is a valid
    // static `CFString` from VideoToolbox.
    let key = unsafe { kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder };
    let mut raw_value: *const CFType = ptr::null();
    // SAFETY: `session` is a valid `VTDecompressionSession`, `key` is a valid `CFString`,
    // and `raw_value` is a valid output slot for a `CFType` pointer.
    let status =
        unsafe { VTSessionCopyProperty(session, key, None, (&raw mut raw_value).cast::<c_void>()) };
    if status != NO_ERR {
        return None;
    }
    let value_ptr = NonNull::new(raw_value.cast_mut())?;
    // SAFETY: `VTSessionCopyProperty` gives one owned retain count on success.
    let value = unsafe { CFRetained::from_raw(value_ptr) };
    value
        .downcast::<CFBoolean>()
        .ok()
        .map(|flag| flag.as_bool())
}

fn create_format_description(
    sps: &[u8],
    pps: &[u8],
) -> Result<CFRetained<CMFormatDescription>, DecodeError> {
    if sps.is_empty() || pps.is_empty() {
        return Err(vt_err(
            DecodeErrorKind::InvalidData,
            "SPS and PPS must not be empty.",
        ));
    }

    let sps_ptr = NonNull::new(sps.as_ptr().cast_mut())
        .ok_or_else(|| vt_err(DecodeErrorKind::Backend, "The SPS pointer is null."))?;
    let pps_ptr = NonNull::new(pps.as_ptr().cast_mut())
        .ok_or_else(|| vt_err(DecodeErrorKind::Backend, "The PPS pointer is null."))?;
    let mut ptrs = [sps_ptr, pps_ptr];
    let mut sizes = [sps.len(), pps.len()];
    let ptrs_ptr = NonNull::from(&mut ptrs).cast::<NonNull<u8>>();
    let sizes_ptr = NonNull::from(&mut sizes).cast::<usize>();
    let mut raw_desc: *const CMFormatDescription = ptr::null();
    let nal_header_len: c_int = 4;

    // SAFETY: `ptrs` and `sizes` hold 2 valid slices for the duration of this call.
    // `raw_desc` is a valid output slot.
    let status = unsafe {
        CMVideoFormatDescriptionCreateFromH264ParameterSets(
            None,
            ptrs.len(),
            ptrs_ptr,
            sizes_ptr,
            nal_header_len,
            NonNull::from(&mut raw_desc),
        )
    };
    if status != NO_ERR {
        return Err(vt_status_err(
            DecodeErrorKind::Backend,
            "CMVideoFormatDescriptionCreateFromH264ParameterSets failed.",
            status,
        ));
    }

    let desc_ptr = NonNull::new(raw_desc.cast_mut()).ok_or_else(|| {
        vt_err(
            DecodeErrorKind::Backend,
            "CMVideoFormatDescriptionCreateFromH264ParameterSets gave null.",
        )
    })?;
    // SAFETY: CoreMedia gives one owned retain count on success.
    Ok(unsafe { CFRetained::from_raw(desc_ptr) })
}

fn create_session(
    format_desc: &CMVideoFormatDescription,
    queue: NonNull<CallbackQueue>,
) -> Result<CFRetained<VTDecompressionSession>, DecodeError> {
    let pixel_format =
        CFNumber::new_i32(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange.cast_signed());
    // SAFETY: `kCVPixelBufferPixelFormatTypeKey` is a valid static `CFString` from CoreVideo.
    let key = unsafe { kCVPixelBufferPixelFormatTypeKey };
    let attrs = CFDictionary::from_slices(&[key], &[&*pixel_format]);

    let callback_record = VTDecompressionOutputCallbackRecord {
        decompressionOutputCallback: Some(output_callback),
        decompressionOutputRefCon: queue.as_ptr().cast::<c_void>(),
    };

    let mut raw_session: *mut VTDecompressionSession = ptr::null_mut();
    // SAFETY: `format_desc` and `attrs` are valid CoreFoundation objects.
    // `callback_record` points to `output_callback` and `queue`, which stays alive until after
    // `VTDecompressionSession::invalidate`. `raw_session` is a valid output slot.
    let status = unsafe {
        VTDecompressionSession::create(
            None,
            format_desc,
            None,
            Some(attrs.as_opaque()),
            &raw const callback_record,
            NonNull::from(&mut raw_session),
        )
    };
    if status != NO_ERR {
        return Err(vt_status_err(
            DecodeErrorKind::Backend,
            "VTDecompressionSessionCreate failed.",
            status,
        ));
    }

    let session_ptr = NonNull::new(raw_session).ok_or_else(|| {
        vt_err(
            DecodeErrorKind::Backend,
            "VTDecompressionSessionCreate gave null.",
        )
    })?;
    // SAFETY: VideoToolbox gives one owned retain count on success.
    let session = unsafe { CFRetained::from_raw(session_ptr) };

    // SAFETY: `kVTDecompressionPropertyKey_RealTime` is a valid static `CFString` from VideoToolbox.
    let real_time_key = unsafe { kVTDecompressionPropertyKey_RealTime };
    // SAFETY: `session` is a valid `VTDecompressionSession`.
    // `kVTDecompressionPropertyKey_RealTime` accepts a `CFBoolean`.
    let rt_status =
        unsafe { VTSessionSetProperty(&session, real_time_key, Some(CFBoolean::new(true))) };
    if rt_status != NO_ERR && rt_status != kVTPropertyNotSupportedErr {
        // SAFETY: `session` is a valid session that this function owns.
        unsafe { session.invalidate() };
        return Err(vt_status_err(
            DecodeErrorKind::Backend,
            "VTSessionSetProperty(RealTime) failed.",
            rt_status,
        ));
    }

    Ok(session)
}

fn create_block_buffer(bytes: &[u8]) -> Result<CFRetained<CMBlockBuffer>, DecodeError> {
    let mut raw_block: *mut CMBlockBuffer = ptr::null_mut();
    // SAFETY: A null `memory_block` with `kCMBlockBufferAssureMemoryNowFlag` asks CoreMedia to
    // allocate `bytes.len()` bytes with the default allocator. `raw_block` is a valid slot.
    let create_status = unsafe {
        CMBlockBuffer::create_with_memory_block(
            None,
            ptr::null_mut(),
            bytes.len(),
            None,
            ptr::null(),
            0,
            bytes.len(),
            kCMBlockBufferAssureMemoryNowFlag,
            NonNull::from(&mut raw_block),
        )
    };
    if create_status != NO_ERR {
        return Err(vt_status_err(
            DecodeErrorKind::Backend,
            "CMBlockBufferCreateWithMemoryBlock failed.",
            create_status,
        ));
    }

    let block_ptr = NonNull::new(raw_block).ok_or_else(|| {
        vt_err(
            DecodeErrorKind::Backend,
            "CMBlockBufferCreateWithMemoryBlock gave null.",
        )
    })?;
    // SAFETY: CoreMedia gives one owned retain count on success.
    let block = unsafe { CFRetained::from_raw(block_ptr) };

    let src_ptr = NonNull::new(bytes.as_ptr().cast_mut().cast::<c_void>())
        .ok_or_else(|| vt_err(DecodeErrorKind::Backend, "The AVCC source pointer is null."))?;
    // SAFETY: `src_ptr` points to `bytes.len()` readable bytes.
    // `block` has at least `bytes.len()` bytes of allocated memory.
    let copy_status = unsafe { CMBlockBuffer::replace_data_bytes(src_ptr, &block, 0, bytes.len()) };
    if copy_status != NO_ERR {
        return Err(vt_status_err(
            DecodeErrorKind::Backend,
            "CMBlockBufferReplaceDataBytes failed.",
            copy_status,
        ));
    }

    Ok(block)
}

fn create_sample_buffer(
    block_buffer: &CMBlockBuffer,
    format_desc: &CMFormatDescription,
    sample_size: usize,
) -> Result<CFRetained<CMSampleBuffer>, DecodeError> {
    let mut raw_sample: *mut CMSampleBuffer = ptr::null_mut();
    // SAFETY: `block_buffer` and `format_desc` are valid CoreMedia objects.
    // `sample_size` is a valid slice of length 1, and `raw_sample` is a valid output slot.
    let status = unsafe {
        CMSampleBuffer::create_ready(
            None,
            Some(block_buffer),
            Some(format_desc),
            1,
            0,
            ptr::null(),
            1,
            &raw const sample_size,
            NonNull::from(&mut raw_sample),
        )
    };
    if status != NO_ERR {
        return Err(vt_status_err(
            DecodeErrorKind::Backend,
            "CMSampleBufferCreateReady failed.",
            status,
        ));
    }

    let sample_ptr = NonNull::new(raw_sample).ok_or_else(|| {
        vt_err(
            DecodeErrorKind::Backend,
            "CMSampleBufferCreateReady gave null.",
        )
    })?;
    // SAFETY: CoreMedia gives one owned retain count on success.
    Ok(unsafe { CFRetained::from_raw(sample_ptr) })
}

struct PixelBufferLockGuard<'a>(&'a CVPixelBuffer);

impl Drop for PixelBufferLockGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: `extract_pixel_buffer` locked `self.0` with `ReadOnly` before it made this guard.
        let _ = unsafe { CVPixelBufferUnlockBaseAddress(self.0, CVPixelBufferLockFlags::ReadOnly) };
    }
}

fn extract_pixel_buffer(pixel_buffer: &CVPixelBuffer) -> Result<Frame, DecodeError> {
    // SAFETY: `pixel_buffer` is a valid `CVPixelBuffer` reference from the callback.
    let lock_status =
        unsafe { CVPixelBufferLockBaseAddress(pixel_buffer, CVPixelBufferLockFlags::ReadOnly) };
    if lock_status != kCVReturnSuccess {
        return Err(vt_status_err(
            DecodeErrorKind::Backend,
            "CVPixelBufferLockBaseAddress failed.",
            lock_status,
        ));
    }
    let _guard = PixelBufferLockGuard(pixel_buffer);

    let pixel_format = CVPixelBufferGetPixelFormatType(pixel_buffer);
    let range = if pixel_format == kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange {
        Range::Limited
    } else if pixel_format == kCVPixelFormatType_420YpCbCr8BiPlanarFullRange {
        Range::Full
    } else {
        return Err(vt_err(
            DecodeErrorKind::Unsupported,
            format!("Unsupported CVPixelBuffer format: 0x{pixel_format:08x}."),
        ));
    };
    let color = ColorSpec {
        matrix: Matrix::Bt709,
        range,
    };

    if !CVPixelBufferIsPlanar(pixel_buffer) || CVPixelBufferGetPlaneCount(pixel_buffer) < 2 {
        return Err(vt_err(
            DecodeErrorKind::Unsupported,
            "CVPixelBuffer does not hold two NV12 planes.",
        ));
    }

    let width = CVPixelBufferGetWidth(pixel_buffer);
    let height = CVPixelBufferGetHeight(pixel_buffer);
    if width == 0 || height == 0 {
        return Err(vt_err(
            DecodeErrorKind::Unsupported,
            format!("CVPixelBuffer has zero size ({width}x{height})."),
        ));
    }

    let chroma_w = width.div_ceil(2);
    let chroma_h = height.div_ceil(2);
    let uv_row_bytes = chroma_w.checked_mul(2).ok_or_else(|| {
        vt_err(
            DecodeErrorKind::Unsupported,
            "Chroma row byte count overflow.",
        )
    })?;

    let y_w = CVPixelBufferGetWidthOfPlane(pixel_buffer, 0);
    let y_h = CVPixelBufferGetHeightOfPlane(pixel_buffer, 0);
    let y_stride = CVPixelBufferGetBytesPerRowOfPlane(pixel_buffer, 0);
    if y_w < width || y_h < height {
        return Err(vt_err(
            DecodeErrorKind::Unsupported,
            format!("Y plane size {y_w}x{y_h} is smaller than frame size {width}x{height}."),
        ));
    }
    if y_stride < width {
        return Err(vt_err(
            DecodeErrorKind::Unsupported,
            format!("Y plane stride {y_stride} is smaller than width {width}."),
        ));
    }

    let uv_w = CVPixelBufferGetWidthOfPlane(pixel_buffer, 1);
    let uv_h = CVPixelBufferGetHeightOfPlane(pixel_buffer, 1);
    let uv_stride = CVPixelBufferGetBytesPerRowOfPlane(pixel_buffer, 1);
    if uv_w < chroma_w || uv_h < chroma_h {
        return Err(vt_err(
            DecodeErrorKind::Unsupported,
            format!(
                "UV plane size {uv_w}x{uv_h} is smaller than chroma size {chroma_w}x{chroma_h}."
            ),
        ));
    }
    if uv_stride < uv_row_bytes {
        return Err(vt_err(
            DecodeErrorKind::Unsupported,
            format!("UV plane stride {uv_stride} is smaller than chroma row bytes {uv_row_bytes}."),
        ));
    }

    let y_ptr = CVPixelBufferGetBaseAddressOfPlane(pixel_buffer, 0).cast::<u8>();
    let uv_ptr = CVPixelBufferGetBaseAddressOfPlane(pixel_buffer, 1).cast::<u8>();
    if y_ptr.is_null() || uv_ptr.is_null() {
        return Err(vt_err(
            DecodeErrorKind::Backend,
            "CVPixelBuffer plane base address is null.",
        ));
    }

    let y_len = y_stride
        .checked_mul(height)
        .ok_or_else(|| vt_err(DecodeErrorKind::Unsupported, "Y plane byte size overflow."))?;
    let uv_len = uv_stride
        .checked_mul(chroma_h)
        .ok_or_else(|| vt_err(DecodeErrorKind::Unsupported, "UV plane byte size overflow."))?;

    // SAFETY: The read-only lock stays active for the lifetime of this slice.
    // CoreVideo guarantees plane 0 holds at least `bytes_per_row * height_of_plane` bytes.
    let y_slice = unsafe { std::slice::from_raw_parts(y_ptr, y_len) };
    // SAFETY: The read-only lock stays active for the lifetime of this slice.
    // CoreVideo guarantees plane 1 holds at least `bytes_per_row * height_of_plane` bytes.
    let uv_slice = unsafe { std::slice::from_raw_parts(uv_ptr, uv_len) };

    nv12_to_i420(y_slice, y_stride, uv_slice, uv_stride, width, height, color)
        .map_err(|err| err.with_backend(BackendKind::VideoToolbox))
}

/// VideoToolbox decompression output callback.
///
/// # Safety
///
/// `decompression_output_ref_con` must be null or a valid pointer to the `CallbackQueue` owned
/// by the live `VtDecoder`. When non-null, `image_buffer` must be a valid `CVPixelBuffer` for
/// the duration of this call.
unsafe extern "C-unwind" fn output_callback(
    decompression_output_ref_con: *mut c_void,
    _source_frame_ref_con: *mut c_void,
    status: i32,
    _info_flags: VTDecodeInfoFlags,
    image_buffer: *mut CVImageBuffer,
    _presentation_time_stamp: CMTime,
    _presentation_duration: CMTime,
) {
    if decompression_output_ref_con.is_null() {
        return;
    }

    let outcome = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `VtDecoder` keeps the `CallbackQueue` alive until after session invalidate.
        let queue = unsafe { &*decompression_output_ref_con.cast::<CallbackQueue>() };
        let item = if status != NO_ERR {
            Err(decode_status_err("VideoToolbox decode callback", status))
        } else if image_buffer.is_null() {
            Err(vt_err(
                DecodeErrorKind::Backend,
                "VideoToolbox decode callback gave a null image buffer.",
            ))
        } else {
            // SAFETY: VideoToolbox guarantees `image_buffer` is valid for this callback call.
            let pixel_buffer = unsafe { &*image_buffer };
            extract_pixel_buffer(pixel_buffer)
        };

        let mut guard = match queue.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.push(item);
    }));

    if outcome.is_err() {
        // SAFETY: `decompression_output_ref_con` is valid as checked above.
        let queue = unsafe { &*decompression_output_ref_con.cast::<CallbackQueue>() };
        let mut guard = match queue.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.push(Err(vt_err(
            DecodeErrorKind::Backend,
            "VideoToolbox decode callback panicked.",
        )));
    }
}
