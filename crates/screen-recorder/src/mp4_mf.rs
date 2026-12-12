//! Windows Media Foundation H.264 + AAC MP4 hardware/software encoder.
//!
//! Zero-idle-footprint design: `MFStartup` and COM initialization occur lazily inside
//! [`probe_hardware_h264_encoders`] and [`Mp4SinkEncoder::create`], and are paired with
//! `MFShutdown` / `CoUninitialize` on drop once all MF COM interfaces are released.

use crate::error::RecorderError;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows::core::{GUID, HRESULT, PCWSTR};
use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFAttributes, IMFSinkWriter, MFAudioFormat_AAC, MFAudioFormat_PCM,
    MFCreateAttributes, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
    MFCreateSinkWriterFromURL, MFMediaType_Audio, MFMediaType_Video, MFShutdown, MFStartup,
    MFTEnumEx, MFVideoFormat_H264, MFVideoFormat_NV12, MFVideoFormat_RGB32,
    MFVideoInterlace_Progressive, MFSTARTUP_NOSOCKET, MFT_CATEGORY_VIDEO_ENCODER,
    MFT_ENUM_FLAG_ASYNCMFT, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_LOCALMFT,
    MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT, MFT_FRIENDLY_NAME_Attribute,
    MFT_REGISTER_TYPE_INFO, MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, MF_MT_AAC_PAYLOAD_TYPE,
    MF_MT_ALL_SAMPLES_INDEPENDENT, MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE,
    MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
    MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
    MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_VERSION,
};
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_MULTITHREADED,
};

/// `MF_SINK_WRITER_DISABLE_THROTTLING` attribute GUID (`{08b845d8-2b74-4afe-9d53-be16d2d5ae4f}`).
const MF_SINK_WRITER_DISABLE_THROTTLING: GUID =
    GUID::from_u128(0x08b845d8_2b74_4afe_9d53_be16d2d5ae4f);

/// `MF_LOW_LATENCY` attribute GUID (`{9c27891a-ed7a-40e1-88e8-b22727a024ee}`).
const MF_LOW_LATENCY: GUID = GUID::from_u128(0x9c27891a_ed7a_40e1_88e8_b22727a024ee);

/// Unified audio sample rate expected by `Mp4SinkEncoder::write_audio_pcm_f32`.
pub const MP4_AUDIO_SAMPLE_RATE: u32 = 48_000;
const MP4_AUDIO_CHANNELS: u32 = 2;

/// RAII guard for COM + Media Foundation lifetime.
///
/// Must always be declared as the **last** field of any struct holding MF COM objects so
/// those objects drop before `MFShutdown()` and `CoUninitialize()` execute.
pub(crate) struct MfSessionGuard {
    com_owned: bool,
}

impl MfSessionGuard {
    pub(crate) fn init() -> Result<Self, RecorderError> {
        let com_hr: HRESULT = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let com_owned = if com_hr == S_OK || com_hr == S_FALSE {
            true
        } else if com_hr == RPC_E_CHANGED_MODE {
            // Thread already initialized COM (e.g. STA); reuse it without uninitializing.
            false
        } else {
            return Err(RecorderError::MediaFoundation(format!(
                "CoInitializeEx failed: 0x{:08X}",
                com_hr.0 as u32
            )));
        };

        if let Err(e) = unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) } {
            if com_owned {
                unsafe { CoUninitialize() };
            }
            return Err(RecorderError::MediaFoundation(format!(
                "MFStartup failed: {e}"
            )));
        }

        Ok(Self { com_owned })
    }
}

impl Drop for MfSessionGuard {
    fn drop(&mut self) {
        let _ = unsafe { MFShutdown() };
        if self.com_owned {
            unsafe { CoUninitialize() };
        }
    }
}

#[inline]
const fn pack_u64(high: u32, low: u32) -> u64 {
    ((high as u64) << 32) | (low as u64)
}

fn to_wide_null(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn read_activate_friendly_name(activate: &IMFActivate) -> Option<String> {
    unsafe {
        let len = activate.GetStringLength(&MFT_FRIENDLY_NAME_Attribute).ok()?;
        let mut buf = vec![0u16; len as usize + 1];
        activate
            .GetString(&MFT_FRIENDLY_NAME_Attribute, &mut buf, None)
            .ok()?;
        let nul_pos = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let name = String::from_utf16_lossy(&buf[..nul_pos]).trim().to_string();
        if name.is_empty() {
            None
        } else {
            Some(name)
        }
    }
}

/// Probe all available hardware and software Media Foundation H.264 video encoders on this machine
/// (e.g. NVIDIA NVENC, Intel Quick Sync Video, Microsoft DX12 AVC, Software H264 Encoder MFT).
///
/// Zero idle footprint: starts and shuts down Media Foundation strictly within this call.
pub fn probe_hardware_h264_encoders() -> Vec<String> {
    let Ok(_guard) = MfSessionGuard::init() else {
        return Vec::new();
    };

    let output_type = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_H264,
    };

    let mut names = Vec::new();

    // Query hardware encoders first, then software/async/local encoders so priority order is clear.
    let passes = [
        (MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER, true),
        (
            MFT_ENUM_FLAG_SYNCMFT
                | MFT_ENUM_FLAG_ASYNCMFT
                | MFT_ENUM_FLAG_LOCALMFT
                | MFT_ENUM_FLAG_SORTANDFILTER,
            false,
        ),
    ];

    for (flags, _is_hw) in passes {
        let mut raw_activates: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count: u32 = 0;

        let enum_res = unsafe {
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_ENCODER,
                flags,
                None,
                Some(&output_type),
                &mut raw_activates,
                &mut count,
            )
        };

        if enum_res.is_ok() && !raw_activates.is_null() {
            unsafe {
                let slice = std::slice::from_raw_parts_mut(raw_activates, count as usize);
                for slot in slice.iter_mut() {
                    if let Some(activate) = slot.take() {
                        if let Some(name) = read_activate_friendly_name(&activate) {
                            if !names.iter().any(|existing| existing == &name) {
                                names.push(name);
                            }
                        }
                        // `activate` drops here before CoTaskMemFree.
                    }
                }
                CoTaskMemFree(Some(raw_activates as *const _));
            }
        }
    }

    names
}

/// Video sample input format negotiated with the Media Foundation sink writer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VideoInputFormat {
    /// Planar Y + interleaved UV 4:2:0 (BT.709 limited range) — natively accepted by NVENC, QSV,
    /// DX12 AVC, and Microsoft SW H.264 MFT without extra color-converter MFT overhead.
    Nv12,
    /// 32-bit BGRA/RGB32 top-down positive stride fallback.
    Rgb32TopDown,
}

/// Hardware/software Media Foundation `IMFSinkWriter` MP4 (H.264 + optional AAC) encoder.
pub struct Mp4SinkEncoder {
    // Declared BEFORE `_mf` so `IMFSinkWriter` is always released before `MFShutdown()`.
    writer: Option<IMFSinkWriter>,
    video_stream_index: u32,
    audio_stream_index: Option<u32>,
    input_width: u32,
    input_height: u32,
    enc_width: u32,
    enc_height: u32,
    input_format: VideoInputFormat,
    hardware_accelerated: bool,
    scratch_buf: Vec<u8>,
    video_frames_written: u64,
    audio_samples_written: u64,
    _mf: MfSessionGuard,
}

impl Mp4SinkEncoder {
    /// Create a new Media Foundation MP4 encoder writing to `path`.
    ///
    /// When `hw_accel` is `true`, requests `MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS` (NVENC /
    /// Intel QSV / DX12 AVC) and automatically falls back to software H.264 encoding if hardware
    /// pipeline initialization fails.
    pub fn create(
        path: &Path,
        width: u32,
        height: u32,
        fps: u32,
        bitrate: u32,
        hw_accel: bool,
        with_audio: bool,
    ) -> Result<Self, RecorderError> {
        if width == 0 || height == 0 {
            return Err(RecorderError::InvalidState(
                "video width and height must be non-zero".into(),
            ));
        }
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }

        let mf = MfSessionGuard::init()?;
        let fps = fps.clamp(1, 120);
        let bitrate = bitrate.max(150_000);
        // H.264 4:2:0 encoders require even width and height (>= 2).
        let enc_width = (width + 1) & !1;
        let enc_height = (height + 1) & !1;

        let wide_path = to_wide_null(path.as_os_str());

        let (writer, video_stream_index, audio_stream_index, input_format, used_hw) =
            if hw_accel {
                match Self::init_pipeline(
                    &wide_path, enc_width, enc_height, fps, bitrate, true, with_audio,
                ) {
                    Ok(ok) => (ok.0, ok.1, ok.2, ok.3, true),
                    Err(hw_err) => {
                        tracing::warn!(
                            "HW H.264 sink writer init failed ({hw_err}); falling back to software encoder"
                        );
                        let ok = Self::init_pipeline(
                            &wide_path, enc_width, enc_height, fps, bitrate, false, with_audio,
                        )?;
                        (ok.0, ok.1, ok.2, ok.3, false)
                    }
                }
            } else {
                let ok = Self::init_pipeline(
                    &wide_path, enc_width, enc_height, fps, bitrate, false, with_audio,
                )?;
                (ok.0, ok.1, ok.2, ok.3, false)
            };

        let scratch_len = match input_format {
            VideoInputFormat::Nv12 => (enc_width as usize) * (enc_height as usize) * 3 / 2,
            VideoInputFormat::Rgb32TopDown => (enc_width as usize) * (enc_height as usize) * 4,
        };

        Ok(Self {
            writer: Some(writer),
            video_stream_index,
            audio_stream_index,
            input_width: width,
            input_height: height,
            enc_width,
            enc_height,
            input_format,
            hardware_accelerated: used_hw,
            scratch_buf: vec![0u8; scratch_len],
            video_frames_written: 0,
            audio_samples_written: 0,
            _mf: mf,
        })
    }

    /// Returns whether this encoder instance is using hardware acceleration.
    pub fn is_hardware_accelerated(&self) -> bool {
        self.hardware_accelerated
    }

    fn init_pipeline(
        wide_path: &[u16],
        enc_width: u32,
        enc_height: u32,
        fps: u32,
        bitrate: u32,
        hw_accel: bool,
        with_audio: bool,
    ) -> Result<(IMFSinkWriter, u32, Option<u32>, VideoInputFormat), RecorderError> {
        // Try NV12 first (preferred by all HW & SW H.264 MFTs), then RGB32 top-down fallback.
        let mut last_err = None;
        for fmt in [VideoInputFormat::Nv12, VideoInputFormat::Rgb32TopDown] {
            match Self::try_open_writer(
                wide_path, enc_width, enc_height, fps, bitrate, hw_accel, with_audio, fmt,
            ) {
                Ok((writer, vid_idx, aud_idx)) => {
                    return Ok((writer, vid_idx, aud_idx, fmt));
                }
                Err(e) => {
                    last_err = Some(e);
                }
            }
        }
        Err(last_err.unwrap_or_else(|| {
            RecorderError::MediaFoundation("failed to configure IMFSinkWriter".into())
        }))
    }

    #[allow(clippy::too_many_arguments)]
    fn try_open_writer(
        wide_path: &[u16],
        enc_width: u32,
        enc_height: u32,
        fps: u32,
        bitrate: u32,
        hw_accel: bool,
        with_audio: bool,
        input_fmt: VideoInputFormat,
    ) -> Result<(IMFSinkWriter, u32, Option<u32>), RecorderError> {
        unsafe {
            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 3)
                .map_err(|e| RecorderError::MediaFoundation(format!("MFCreateAttributes: {e}")))?;
            let attrs = attrs.ok_or_else(|| {
                RecorderError::MediaFoundation("MFCreateAttributes returned null".into())
            })?;

            attrs
                .SetUINT32(
                    &MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
                    u32::from(hw_accel),
                )
                .map_err(|e| {
                    RecorderError::MediaFoundation(format!("SetUINT32(HW_TRANSFORMS): {e}"))
                })?;
            let _ = attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1);
            if hw_accel {
                let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            }

            let writer = MFCreateSinkWriterFromURL(
                PCWSTR(wide_path.as_ptr()),
                None,
                &attrs,
            )
            .map_err(|e| {
                RecorderError::MediaFoundation(format!("MFCreateSinkWriterFromURL: {e}"))
            })?;

            // 1. Configure H.264 video output stream.
            let out_video = MFCreateMediaType()
                .map_err(|e| RecorderError::MediaFoundation(format!("MFCreateMediaType: {e}")))?;
            out_video
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| RecorderError::MediaFoundation(format!("video major type: {e}")))?;
            out_video
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
                .map_err(|e| RecorderError::MediaFoundation(format!("video subtype H264: {e}")))?;
            out_video
                .SetUINT32(&MF_MT_AVG_BITRATE, bitrate)
                .map_err(|e| RecorderError::MediaFoundation(format!("video bitrate: {e}")))?;
            out_video
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| RecorderError::MediaFoundation(format!("video interlace: {e}")))?;
            out_video
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(enc_width, enc_height))
                .map_err(|e| RecorderError::MediaFoundation(format!("video frame size: {e}")))?;
            out_video
                .SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))
                .map_err(|e| RecorderError::MediaFoundation(format!("video frame rate: {e}")))?;
            out_video
                .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))
                .map_err(|e| RecorderError::MediaFoundation(format!("video PAR: {e}")))?;

            let video_stream_index = writer
                .AddStream(&out_video)
                .map_err(|e| RecorderError::MediaFoundation(format!("AddStream(video): {e}")))?;

            // 2. Configure uncompressed video input type (NV12 or RGB32 top-down).
            let in_video = MFCreateMediaType()
                .map_err(|e| RecorderError::MediaFoundation(format!("MFCreateMediaType in: {e}")))?;
            in_video
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| RecorderError::MediaFoundation(format!("in video major: {e}")))?;
            match input_fmt {
                VideoInputFormat::Nv12 => {
                    in_video
                        .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
                        .map_err(|e| RecorderError::MediaFoundation(format!("in NV12: {e}")))?;
                    in_video
                        .SetUINT32(&MF_MT_DEFAULT_STRIDE, enc_width)
                        .map_err(|e| RecorderError::MediaFoundation(format!("NV12 stride: {e}")))?;
                }
                VideoInputFormat::Rgb32TopDown => {
                    in_video
                        .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
                        .map_err(|e| RecorderError::MediaFoundation(format!("in RGB32: {e}")))?;
                    in_video
                        .SetUINT32(&MF_MT_DEFAULT_STRIDE, enc_width * 4)
                        .map_err(|e| RecorderError::MediaFoundation(format!("RGB32 stride: {e}")))?;
                }
            }
            in_video
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| RecorderError::MediaFoundation(format!("in video interlace: {e}")))?;
            in_video
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(enc_width, enc_height))
                .map_err(|e| RecorderError::MediaFoundation(format!("in video frame size: {e}")))?;
            in_video
                .SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))
                .map_err(|e| RecorderError::MediaFoundation(format!("in video frame rate: {e}")))?;
            in_video
                .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))
                .map_err(|e| RecorderError::MediaFoundation(format!("in video PAR: {e}")))?;

            writer
                .SetInputMediaType(video_stream_index, &in_video, None)
                .map_err(|e| {
                    RecorderError::MediaFoundation(format!("SetInputMediaType(video): {e}"))
                })?;

            // 3. Optional AAC stereo audio stream (48 kHz 16-bit PCM input).
            let audio_stream_index = if with_audio {
                let out_audio = MFCreateMediaType().map_err(|e| {
                    RecorderError::MediaFoundation(format!("MFCreateMediaType(aac): {e}"))
                })?;
                out_audio
                    .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
                    .map_err(|e| RecorderError::MediaFoundation(format!("audio major: {e}")))?;
                out_audio
                    .SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)
                    .map_err(|e| RecorderError::MediaFoundation(format!("audio AAC: {e}")))?;
                out_audio
                    .SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)
                    .map_err(|e| RecorderError::MediaFoundation(format!("aac bps: {e}")))?;
                out_audio
                    .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, MP4_AUDIO_SAMPLE_RATE)
                    .map_err(|e| RecorderError::MediaFoundation(format!("aac rate: {e}")))?;
                out_audio
                    .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, MP4_AUDIO_CHANNELS)
                    .map_err(|e| RecorderError::MediaFoundation(format!("aac ch: {e}")))?;
                out_audio
                    .SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 24_000)
                    .map_err(|e| RecorderError::MediaFoundation(format!("aac bitrate: {e}")))?;
                out_audio
                    .SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)
                    .map_err(|e| RecorderError::MediaFoundation(format!("aac payload: {e}")))?;
                out_audio
                    .SetUINT32(&MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, 0x29)
                    .map_err(|e| RecorderError::MediaFoundation(format!("aac profile: {e}")))?;

                let aud_idx = writer.AddStream(&out_audio).map_err(|e| {
                    RecorderError::MediaFoundation(format!("AddStream(audio): {e}"))
                })?;

                let in_audio = MFCreateMediaType().map_err(|e| {
                    RecorderError::MediaFoundation(format!("MFCreateMediaType(pcm): {e}"))
                })?;
                in_audio
                    .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
                    .map_err(|e| RecorderError::MediaFoundation(format!("pcm major: {e}")))?;
                in_audio
                    .SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)
                    .map_err(|e| RecorderError::MediaFoundation(format!("pcm subtype: {e}")))?;
                in_audio
                    .SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)
                    .map_err(|e| RecorderError::MediaFoundation(format!("pcm bps: {e}")))?;
                in_audio
                    .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, MP4_AUDIO_SAMPLE_RATE)
                    .map_err(|e| RecorderError::MediaFoundation(format!("pcm rate: {e}")))?;
                in_audio
                    .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, MP4_AUDIO_CHANNELS)
                    .map_err(|e| RecorderError::MediaFoundation(format!("pcm ch: {e}")))?;
                let block_align = MP4_AUDIO_CHANNELS * 2;
                in_audio
                    .SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block_align)
                    .map_err(|e| RecorderError::MediaFoundation(format!("pcm align: {e}")))?;
                in_audio
                    .SetUINT32(
                        &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
                        MP4_AUDIO_SAMPLE_RATE * block_align,
                    )
                    .map_err(|e| RecorderError::MediaFoundation(format!("pcm avg bytes: {e}")))?;
                in_audio
                    .SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)
                    .map_err(|e| RecorderError::MediaFoundation(format!("pcm indep: {e}")))?;

                writer
                    .SetInputMediaType(aud_idx, &in_audio, None)
                    .map_err(|e| {
                        RecorderError::MediaFoundation(format!("SetInputMediaType(audio): {e}"))
                    })?;

                Some(aud_idx)
            } else {
                None
            };

            writer
                .BeginWriting()
                .map_err(|e| RecorderError::MediaFoundation(format!("BeginWriting: {e}")))?;

            Ok((writer, video_stream_index, audio_stream_index))
        }
    }

    /// Encode a single top-down BGRA8 video frame (`width * height * 4` bytes).
    ///
    /// `timestamp_hns` and `duration_hns` are in 100-nanosecond Media Foundation units
    /// (`1 ms = 10_000 hns`).
    pub fn write_video_frame_bgra(
        &mut self,
        bgra: &[u8],
        timestamp_hns: i64,
        duration_hns: i64,
    ) -> Result<(), RecorderError> {
        let expected_min = (self.input_width as usize) * (self.input_height as usize) * 4;
        if bgra.len() < expected_min {
            return Err(RecorderError::InvalidState(format!(
                "BGRA buffer too small: got {}, expected at least {expected_min}",
                bgra.len()
            )));
        }

        let writer = self.writer.as_ref().ok_or_else(|| {
            RecorderError::InvalidState("Mp4SinkEncoder already finalized".into())
        })?;

        match self.input_format {
            VideoInputFormat::Nv12 => {
                convert_bgra_to_nv12(
                    bgra,
                    self.input_width as usize,
                    self.input_height as usize,
                    self.enc_width as usize,
                    self.enc_height as usize,
                    &mut self.scratch_buf,
                );
            }
            VideoInputFormat::Rgb32TopDown => {
                copy_bgra_padded(
                    bgra,
                    self.input_width as usize,
                    self.input_height as usize,
                    self.enc_width as usize,
                    self.enc_height as usize,
                    &mut self.scratch_buf,
                );
            }
        }

        write_mf_sample(
            writer,
            self.video_stream_index,
            &self.scratch_buf,
            timestamp_hns,
            duration_hns.max(1),
        )?;
        self.video_frames_written += 1;
        Ok(())
    }

    /// Encode interleaved stereo `f32` PCM samples (`48 kHz`, `-1.0..=1.0`) to the AAC stream.
    ///
    /// No-op if the encoder was created with `with_audio = false` or `interleaved_stereo` is empty.
    pub fn write_audio_pcm_f32(
        &mut self,
        interleaved_stereo: &[f32],
        timestamp_hns: i64,
    ) -> Result<(), RecorderError> {
        let Some(audio_idx) = self.audio_stream_index else {
            return Ok(());
        };
        let frame_count = interleaved_stereo.len() / 2;
        if frame_count == 0 {
            return Ok(());
        }

        let writer = self.writer.as_ref().ok_or_else(|| {
            RecorderError::InvalidState("Mp4SinkEncoder already finalized".into())
        })?;

        // Convert stereo f32 -> interleaved stereo i16 LE in chunks (~100 ms each) so AAC
        // packet buffering stays low-memory and deterministic.
        const FRAMES_PER_CHUNK: usize = 4_800; // 100 ms @ 48 kHz
        let mut pcm_bytes = Vec::with_capacity(FRAMES_PER_CHUNK * 4);
        let mut offset_frames = 0usize;

        while offset_frames < frame_count {
            let chunk_frames = (frame_count - offset_frames).min(FRAMES_PER_CHUNK);
            pcm_bytes.clear();
            let start = offset_frames * 2;
            let end = start + chunk_frames * 2;
            for &sample in &interleaved_stereo[start..end] {
                let clamped = sample.clamp(-1.0, 1.0);
                let s16 = (clamped * 32767.0).round() as i16;
                pcm_bytes.extend_from_slice(&s16.to_le_bytes());
            }

            let chunk_ts = timestamp_hns
                + ((offset_frames as i64) * 10_000_000) / (MP4_AUDIO_SAMPLE_RATE as i64);
            let chunk_dur =
                ((chunk_frames as i64) * 10_000_000) / (MP4_AUDIO_SAMPLE_RATE as i64);

            write_mf_sample(writer, audio_idx, &pcm_bytes, chunk_ts, chunk_dur.max(1))?;
            self.audio_samples_written += chunk_frames as u64;
            offset_frames += chunk_frames;
        }

        Ok(())
    }

    /// Finalize the MP4 container (writes `moov` atom, flushes encoder queues) and release MF.
    pub fn finish(mut self) -> Result<(), RecorderError> {
        if self.audio_stream_index.is_some() && self.audio_samples_written == 0 && self.video_frames_written > 0 {
            // Write 1 short silent AAC frame (1024 stereo samples) so MF Finalize() never fails
            // when an audio stream was configured on a completely silent desktop recording.
            let silence = vec![0.0f32; 1024 * 2];
            let _ = self.write_audio_pcm_f32(&silence, 0);
        }
        let writer = self.writer.take().ok_or_else(|| {
            RecorderError::InvalidState("Mp4SinkEncoder already finalized".into())
        })?;
        if self.video_frames_written == 0 {
            drop(writer);
            return Err(RecorderError::InvalidState(
                "cannot finalize MP4 with zero video frames".into(),
            ));
        }
        let res = unsafe { writer.Finalize() };
        drop(writer);
        res.map_err(|e| RecorderError::MediaFoundation(format!("Finalize failed: {e}")))
    }
}

fn write_mf_sample(
    writer: &IMFSinkWriter,
    stream_index: u32,
    bytes: &[u8],
    timestamp_hns: i64,
    duration_hns: i64,
) -> Result<(), RecorderError> {
    unsafe {
        let buffer = MFCreateMemoryBuffer(bytes.len() as u32)
            .map_err(|e| RecorderError::MediaFoundation(format!("MFCreateMemoryBuffer: {e}")))?;

        let mut dst_ptr: *mut u8 = std::ptr::null_mut();
        buffer
            .Lock(&mut dst_ptr, None, None)
            .map_err(|e| RecorderError::MediaFoundation(format!("IMFMediaBuffer::Lock: {e}")))?;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst_ptr, bytes.len());
        buffer
            .Unlock()
            .map_err(|e| RecorderError::MediaFoundation(format!("IMFMediaBuffer::Unlock: {e}")))?;
        buffer
            .SetCurrentLength(bytes.len() as u32)
            .map_err(|e| RecorderError::MediaFoundation(format!("SetCurrentLength: {e}")))?;

        let sample = MFCreateSample()
            .map_err(|e| RecorderError::MediaFoundation(format!("MFCreateSample: {e}")))?;
        sample
            .AddBuffer(&buffer)
            .map_err(|e| RecorderError::MediaFoundation(format!("AddBuffer: {e}")))?;
        sample
            .SetSampleTime(timestamp_hns)
            .map_err(|e| RecorderError::MediaFoundation(format!("SetSampleTime: {e}")))?;
        sample
            .SetSampleDuration(duration_hns)
            .map_err(|e| RecorderError::MediaFoundation(format!("SetSampleDuration: {e}")))?;

        writer
            .WriteSample(stream_index, &sample)
            .map_err(|e| RecorderError::MediaFoundation(format!("WriteSample: {e}")))?;
    }
    Ok(())
}

/// Copy top-down BGRA into a potentially even-padded RGB32 buffer by clamping edge pixels.
fn copy_bgra_padded(
    src: &[u8],
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
    dst: &mut [u8],
) {
    let src_stride = src_w * 4;
    let dst_stride = dst_w * 4;
    for y in 0..dst_h {
        let sy = y.min(src_h - 1);
        let src_row = &src[sy * src_stride..(sy + 1) * src_stride];
        let dst_row = &mut dst[y * dst_stride..(y + 1) * dst_stride];
        dst_row[..src_stride].copy_from_slice(src_row);
        if dst_w > src_w {
            let last_px = &src_row[src_stride - 4..src_stride];
            for x in src_w..dst_w {
                dst_row[x * 4..x * 4 + 4].copy_from_slice(last_px);
            }
        }
    }
}

/// Fast integer BT.709 limited-range BGRA8 -> NV12 converter with automatic even-edge padding.
///
/// Output layout: `dst_w * dst_h` bytes Y plane followed by `dst_w * (dst_h / 2)` bytes
/// interleaved `(U, V)` plane.
pub(crate) fn convert_bgra_to_nv12(
    src: &[u8],
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
    dst: &mut [u8],
) {
    let y_plane_size = dst_w * dst_h;
    let (y_plane, uv_plane) = dst.split_at_mut(y_plane_size);
    let src_stride = src_w * 4;

    // 1. Luma (Y) plane — BT.709 limited range [16..235]
    for y in 0..dst_h {
        let sy = y.min(src_h - 1);
        let src_row = &src[sy * src_stride..(sy + 1) * src_stride];
        let y_row = &mut y_plane[y * dst_w..(y + 1) * dst_w];
        for (x, y_out) in y_row.iter_mut().enumerate() {
            let sx = x.min(src_w - 1) * 4;
            let b = src_row[sx] as i32;
            let g = src_row[sx + 1] as i32;
            let r = src_row[sx + 2] as i32;
            let luma = ((47 * r + 157 * g + 16 * b + 128) >> 8) + 16;
            *y_out = luma.clamp(16, 235) as u8;
        }
    }

    // 2. Chroma (UV interleaved) plane — 2x2 box average, BT.709 limited range [16..240]
    let uv_rows = dst_h / 2;
    let uv_cols = dst_w / 2;
    for by in 0..uv_rows {
        let sy0 = (by * 2).min(src_h - 1);
        let sy1 = (by * 2 + 1).min(src_h - 1);
        let row0 = &src[sy0 * src_stride..(sy0 + 1) * src_stride];
        let row1 = &src[sy1 * src_stride..(sy1 + 1) * src_stride];
        let uv_row = &mut uv_plane[by * dst_w..(by + 1) * dst_w];

        for bx in 0..uv_cols {
            let sx0 = (bx * 2).min(src_w - 1) * 4;
            let sx1 = (bx * 2 + 1).min(src_w - 1) * 4;

            let b = (row0[sx0] as i32
                + row0[sx1] as i32
                + row1[sx0] as i32
                + row1[sx1] as i32
                + 2)
                >> 2;
            let g = (row0[sx0 + 1] as i32
                + row0[sx1 + 1] as i32
                + row1[sx0 + 1] as i32
                + row1[sx1 + 1] as i32
                + 2)
                >> 2;
            let r = (row0[sx0 + 2] as i32
                + row0[sx1 + 2] as i32
                + row1[sx0 + 2] as i32
                + row1[sx1 + 2] as i32
                + 2)
                >> 2;

            let u = ((-26 * r - 87 * g + 112 * b + 128) >> 8) + 128;
            let v = ((112 * r - 102 * g - 10 * b + 128) >> 8) + 128;
            uv_row[bx * 2] = u.clamp(16, 240) as u8;
            uv_row[bx * 2 + 1] = v.clamp(16, 240) as u8;
        }
    }
}

/// Recommended video bitrate (bps) for the given resolution, FPS, and PixPin quality preset.
pub fn recommended_mp4_bitrate(
    width: u32,
    height: u32,
    fps: u32,
    quality: core_types::RecordingQuality,
) -> u32 {
    let pixels_per_sec = (width as f64) * (height as f64) * (fps.max(1) as f64);
    let (bpp, min_br, max_br) = match quality {
        core_types::RecordingQuality::Light => (0.05, 400_000.0, 4_000_000.0),
        core_types::RecordingQuality::Standard => (0.11, 900_000.0, 12_000_000.0),
        core_types::RecordingQuality::Original => (0.24, 2_000_000.0, 32_000_000.0),
    };
    (pixels_per_sec * bpp).clamp(min_br, max_br) as u32
}
