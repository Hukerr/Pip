//! Dual-track WASAPI audio capture (System Render Loopback + Microphone Capture)
//! and non-destructive audio mixer with independent volume, mute, and soft-clipping.

use crate::error::RecorderError;
use core_types::AudioMixConfig;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::core::{GUID, HRESULT};
use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator,
    MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_LOOPBACK, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVE_FORMAT_PCM,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};

/// Unified output sample rate (48 kHz interleaved stereo `f32`) matching AAC input.
pub const TARGET_SAMPLE_RATE: u32 = 48_000;

const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

/// `KSDATAFORMAT_SUBTYPE_PCM` (`{00000001-0000-0010-8000-00aa00389b71}`).
const KSDATAFORMAT_SUBTYPE_PCM: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
/// `KSDATAFORMAT_SUBTYPE_IEEE_FLOAT` (`{00000003-0000-0010-8000-00aa00389b71}`).
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID =
    GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

struct ThreadComGuard {
    owned: bool,
}

impl ThreadComGuard {
    fn init() -> Result<Self, String> {
        let hr: HRESULT = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self { owned: true })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self { owned: false })
        } else {
            Err(format!("CoInitializeEx failed: 0x{:08X}", hr.0 as u32))
        }
    }
}

impl Drop for ThreadComGuard {
    fn drop(&mut self) {
        if self.owned {
            unsafe { CoUninitialize() };
        }
    }
}

struct CoTaskMemWaveFormat(*mut WAVEFORMATEX);

impl Drop for CoTaskMemWaveFormat {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CoTaskMemFree(Some(self.0 as *const _)) };
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SampleEncoding {
    Float32,
    Pcm16,
    Pcm24,
    Pcm32,
    Pcm8,
}

#[derive(Debug, Clone, Copy)]
struct ParsedWaveFormat {
    channels: usize,
    sample_rate: u32,
    block_align: usize,
    encoding: SampleEncoding,
}

unsafe fn parse_wave_format(ptr: *const WAVEFORMATEX) -> Option<ParsedWaveFormat> {
    if ptr.is_null() {
        return None;
    }
    let wf = unsafe { std::ptr::read_unaligned(ptr) };
    let channels = wf.nChannels as usize;
    let sample_rate = wf.nSamplesPerSec;
    let bits = wf.wBitsPerSample;
    let block_align = wf.nBlockAlign as usize;
    if channels == 0 || sample_rate == 0 || block_align == 0 {
        return None;
    }

    let is_float = if wf.wFormatTag == WAVE_FORMAT_IEEE_FLOAT {
        true
    } else if wf.wFormatTag == WAVE_FORMAT_PCM as u16 {
        false
    } else if wf.wFormatTag == WAVE_FORMAT_EXTENSIBLE && wf.cbSize >= 22 {
        let ext = unsafe { std::ptr::read_unaligned(ptr as *const WAVEFORMATEXTENSIBLE) };
        let subformat = ext.SubFormat;
        if subformat == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT {
            true
        } else if subformat == KSDATAFORMAT_SUBTYPE_PCM {
            false
        } else {
            return None;
        }
    } else {
        return None;
    };

    let encoding = match (is_float, bits) {
        (true, 32) => SampleEncoding::Float32,
        (false, 16) => SampleEncoding::Pcm16,
        (false, 24) => SampleEncoding::Pcm24,
        (false, 32) => SampleEncoding::Pcm32,
        (false, 8) => SampleEncoding::Pcm8,
        _ => return None,
    };

    Some(ParsedWaveFormat {
        channels,
        sample_rate,
        block_align,
        encoding,
    })
}

/// Convert a raw WASAPI packet into interleaved stereo `f32` samples at the device's native rate.
fn decode_packet_to_stereo_f32(
    raw: &[u8],
    frame_count: usize,
    fmt: ParsedWaveFormat,
    silent: bool,
    out_stereo: &mut Vec<f32>,
) {
    out_stereo.clear();
    out_stereo.reserve(frame_count * 2);
    if silent {
        out_stereo.resize(frame_count * 2, 0.0);
        return;
    }

    let bytes_per_sample = match fmt.encoding {
        SampleEncoding::Float32 | SampleEncoding::Pcm32 => 4,
        SampleEncoding::Pcm24 => 3,
        SampleEncoding::Pcm16 => 2,
        SampleEncoding::Pcm8 => 1,
    };

    for frame_idx in 0..frame_count {
        let base = frame_idx * fmt.block_align;
        if base + fmt.channels * bytes_per_sample > raw.len() {
            break;
        }
        let read_ch = |ch: usize| -> f32 {
            let off = base + ch * bytes_per_sample;
            match fmt.encoding {
                SampleEncoding::Float32 => {
                    f32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]])
                        .clamp(-4.0, 4.0)
                }
                SampleEncoding::Pcm16 => {
                    let s = i16::from_le_bytes([raw[off], raw[off + 1]]);
                    (s as f32) / 32768.0
                }
                SampleEncoding::Pcm24 => {
                    // Sign-extend 24-bit signed little-endian integer.
                    let b0 = raw[off] as i32;
                    let b1 = (raw[off + 1] as i32) << 8;
                    let b2 = ((raw[off + 2] as i8) as i32) << 16;
                    ((b0 | b1 | b2) as f32) / 8_388_608.0
                }
                SampleEncoding::Pcm32 => {
                    let s = i32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]]);
                    (s as f32) / 2_147_483_648.0
                }
                SampleEncoding::Pcm8 => ((raw[off] as f32) - 128.0) / 128.0,
            }
        };

        let (left, right) = if fmt.channels == 1 {
            let m = read_ch(0);
            (m, m)
        } else if fmt.channels == 2 {
            (read_ch(0), read_ch(1))
        } else {
            // Downmix multi-channel (e.g. 5.1/7.1) preserving front L/R + center/surround energy.
            let mut l = read_ch(0);
            let mut r = read_ch(1);
            if fmt.channels >= 3 {
                let c = read_ch(2) * std::f32::consts::FRAC_1_SQRT_2;
                l += c;
                r += c;
            }
            if fmt.channels >= 6 {
                l += read_ch(4) * 0.5;
                r += read_ch(5) * 0.5;
            }
            (l.clamp(-1.5, 1.5), r.clamp(-1.5, 1.5))
        };

        out_stereo.push(left);
        out_stereo.push(right);
    }
}

/// Stateful linear resampler for interleaved stereo `f32` converting `src_rate -> TARGET_SAMPLE_RATE`.
struct StereoLinearResampler {
    src_rate: u32,
    dst_rate: u32,
    phase: f64,
    prev_l: f32,
    prev_r: f32,
    has_prev: bool,
}

impl StereoLinearResampler {
    fn new(src_rate: u32, dst_rate: u32) -> Self {
        Self {
            src_rate: src_rate.max(1),
            dst_rate: dst_rate.max(1),
            phase: 0.0,
            prev_l: 0.0,
            prev_r: 0.0,
            has_prev: false,
        }
    }

    fn process(&mut self, input_stereo: &[f32], out_stereo: &mut Vec<f32>) {
        let in_frames = input_stereo.len() / 2;
        if in_frames == 0 {
            return;
        }
        if self.src_rate == self.dst_rate {
            out_stereo.extend_from_slice(&input_stereo[..in_frames * 2]);
            self.prev_l = input_stereo[(in_frames - 1) * 2];
            self.prev_r = input_stereo[(in_frames - 1) * 2 + 1];
            self.has_prev = true;
            return;
        }

        let step = (self.src_rate as f64) / (self.dst_rate as f64);
        let in_frames_f = in_frames as f64;
        let est_out = ((in_frames_f / step).ceil() as usize + 2) * 2;
        out_stereo.reserve(est_out);

        while self.phase < in_frames_f {
            let idx = self.phase.floor() as isize;
            let frac = (self.phase - (idx as f64)) as f32;

            let (l0, r0) = if idx < 0 {
                if self.has_prev {
                    (self.prev_l, self.prev_r)
                } else {
                    (input_stereo[0], input_stereo[1])
                }
            } else {
                let i = (idx as usize).min(in_frames - 1);
                (input_stereo[i * 2], input_stereo[i * 2 + 1])
            };

            let next_i = ((idx + 1).max(0) as usize).min(in_frames - 1);
            let (l1, r1) = (input_stereo[next_i * 2], input_stereo[next_i * 2 + 1]);

            out_stereo.push(l0 + (l1 - l0) * frac);
            out_stereo.push(r0 + (r1 - r0) * frac);
            self.phase += step;
        }

        self.phase -= in_frames_f;
        self.prev_l = input_stereo[(in_frames - 1) * 2];
        self.prev_r = input_stereo[(in_frames - 1) * 2 + 1];
        self.has_prev = true;
    }
}

/// Capture thread routine for either system loopback (`is_loopback = true`) or microphone (`false`).
fn run_wasapi_capture_loop(
    is_loopback: bool,
    stop_flag: Arc<AtomicBool>,
    paused_flag: Arc<AtomicBool>,
    available_flag: Arc<AtomicBool>,
) -> Vec<f32> {
    let label = if is_loopback {
        "WASAPI loopback"
    } else {
        "WASAPI mic"
    };

    let Ok(_com) = ThreadComGuard::init() else {
        tracing::warn!("{label}: COM initialization failed; continuing without track");
        return Vec::new();
    };

    let init_result = unsafe {
        let enumerator: IMMDeviceEnumerator =
            match CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) {
                Ok(e) => e,
                Err(e) => {
                    tracing::warn!("{label}: CoCreateInstance(MMDeviceEnumerator) failed: {e}");
                    return Vec::new();
                }
            };

        let flow = if is_loopback { eRender } else { eCapture };
        let device = match enumerator.GetDefaultAudioEndpoint(flow, eConsole) {
            Ok(d) => d,
            Err(e) => {
                tracing::warn!("{label}: default audio endpoint unavailable ({e}); skipping track");
                return Vec::new();
            }
        };

        let audio_client: IAudioClient = match device.Activate(CLSCTX_ALL, None) {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!("{label}: IAudioClient activation failed: {e}");
                return Vec::new();
            }
        };

        let mix_fmt_ptr = match audio_client.GetMixFormat() {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!("{label}: GetMixFormat failed: {e}");
                return Vec::new();
            }
        };
        let mix_fmt_guard = CoTaskMemWaveFormat(mix_fmt_ptr);

        let Some(parsed_fmt) = parse_wave_format(mix_fmt_guard.0) else {
            tracing::warn!("{label}: unsupported device mix format");
            return Vec::new();
        };

        let stream_flags = if is_loopback {
            AUDCLNT_STREAMFLAGS_LOOPBACK
        } else {
            0
        };
        // 100 ms buffer (in 100-ns units).
        let buffer_duration_hns: i64 = 1_000_000;

        if let Err(e) = audio_client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            stream_flags,
            buffer_duration_hns,
            0,
            mix_fmt_guard.0,
            None,
        ) {
            tracing::warn!("{label}: IAudioClient::Initialize failed: {e}");
            return Vec::new();
        }

        let capture_client: IAudioCaptureClient = match audio_client.GetService() {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!("{label}: GetService(IAudioCaptureClient) failed: {e}");
                return Vec::new();
            }
        };

        if let Err(e) = audio_client.Start() {
            tracing::warn!("{label}: IAudioClient::Start failed: {e}");
            return Vec::new();
        }

        (audio_client, capture_client, parsed_fmt)
    };

    let (audio_client, capture_client, parsed_fmt) = init_result;
    available_flag.store(true, Ordering::Release);

    let mut resampler = StereoLinearResampler::new(parsed_fmt.sample_rate, TARGET_SAMPLE_RATE);
    let mut native_stereo_scratch = Vec::with_capacity(4096);
    let mut resampled_scratch = Vec::with_capacity(4096);
    let mut output_pcm: Vec<f32> = Vec::with_capacity(TARGET_SAMPLE_RATE as usize * 2);

    let mut active_duration = Duration::ZERO;
    let mut last_tick = Instant::now();

    while !stop_flag.load(Ordering::Acquire) {
        let now = Instant::now();
        let dt = now.saturating_duration_since(last_tick);
        last_tick = now;

        let is_paused = paused_flag.load(Ordering::Acquire);
        if !is_paused {
            active_duration += dt;
        }

        let mut got_packet = false;
        loop {
            let packet_len = match unsafe { capture_client.GetNextPacketSize() } {
                Ok(n) => n,
                Err(_) => break,
            };
            if packet_len == 0 {
                break;
            }
            got_packet = true;

            let mut data_ptr: *mut u8 = std::ptr::null_mut();
            let mut num_frames: u32 = 0;
            let mut flags: u32 = 0;

            if unsafe {
                capture_client.GetBuffer(&mut data_ptr, &mut num_frames, &mut flags, None, None)
            }
            .is_err()
            {
                break;
            }

            if !is_paused && num_frames > 0 {
                let silent =
                    (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0 || data_ptr.is_null();
                let byte_len = (num_frames as usize) * parsed_fmt.block_align;
                let slice = if silent {
                    &[][..]
                } else {
                    unsafe { std::slice::from_raw_parts(data_ptr, byte_len) }
                };

                decode_packet_to_stereo_f32(
                    slice,
                    num_frames as usize,
                    parsed_fmt,
                    silent,
                    &mut native_stereo_scratch,
                );
                resampled_scratch.clear();
                resampler.process(&native_stereo_scratch, &mut resampled_scratch);

                // For loopback capture, Windows pauses packet delivery during total desktop
                // silence. If active timeline drifted ahead by > 50 ms before sound resumed,
                // insert silence so audio stays aligned with video timestamps.
                if is_loopback {
                    let expected_frames =
                        (active_duration.as_secs_f64() * (TARGET_SAMPLE_RATE as f64)) as usize;
                    let cur_frames = output_pcm.len() / 2;
                    let incoming_frames = resampled_scratch.len() / 2;
                    let target_pre_frames = expected_frames.saturating_sub(incoming_frames);
                    if target_pre_frames > cur_frames + (TARGET_SAMPLE_RATE as usize / 20) {
                        output_pcm.resize(target_pre_frames * 2, 0.0);
                    }
                }

                output_pcm.extend_from_slice(&resampled_scratch);
            }

            let _ = unsafe { capture_client.ReleaseBuffer(num_frames) };
        }

        if !got_packet {
            thread::sleep(Duration::from_millis(5));
        }
    }

    let _ = unsafe { audio_client.Stop() };
    output_pcm
}

/// Dual-track WASAPI audio capture managing independent System Loopback and Microphone threads.
///
/// Zero idle footprint: threads and COM audio clients exist only between [`Self::start`] and
/// [`Self::stop`] (or `Drop`).
pub struct WasapiAudioCapture {
    stop_flag: Arc<AtomicBool>,
    paused_flag: Arc<AtomicBool>,
    system_available: Arc<AtomicBool>,
    mic_available: Arc<AtomicBool>,
    system_thread: Option<JoinHandle<Vec<f32>>>,
    mic_thread: Option<JoinHandle<Vec<f32>>>,
}

impl WasapiAudioCapture {
    /// Start capturing enabled audio tracks (system loopback and/or microphone) into separate
    /// 48 kHz interleaved stereo `f32` PCM buffers.
    ///
    /// Missing audio devices are handled gracefully without failing the recording session.
    pub fn start(config: AudioMixConfig) -> Result<Self, RecorderError> {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let paused_flag = Arc::new(AtomicBool::new(false));
        let system_available = Arc::new(AtomicBool::new(false));
        let mic_available = Arc::new(AtomicBool::new(false));

        let system_thread = if config.record_system_audio {
            let stop = Arc::clone(&stop_flag);
            let paused = Arc::clone(&paused_flag);
            let avail = Arc::clone(&system_available);
            Some(
                thread::Builder::new()
                    .name("swiftpin-wasapi-sys".into())
                    .spawn(move || run_wasapi_capture_loop(true, stop, paused, avail))
                    .map_err(|e| RecorderError::Wasapi(format!("spawn loopback thread: {e}")))?,
            )
        } else {
            None
        };

        let mic_thread = if config.record_microphone {
            let stop = Arc::clone(&stop_flag);
            let paused = Arc::clone(&paused_flag);
            let avail = Arc::clone(&mic_available);
            Some(
                thread::Builder::new()
                    .name("swiftpin-wasapi-mic".into())
                    .spawn(move || run_wasapi_capture_loop(false, stop, paused, avail))
                    .map_err(|e| RecorderError::Wasapi(format!("spawn mic thread: {e}")))?,
            )
        } else {
            None
        };

        Ok(Self {
            stop_flag,
            paused_flag,
            system_available,
            mic_available,
            system_thread,
            mic_thread,
        })
    }

    /// Pause or resume capturing audio samples (discards incoming packets while paused).
    pub fn set_paused(&self, paused: bool) {
        self.paused_flag.store(paused, Ordering::Release);
    }

    /// Returns whether the system loopback endpoint initialized successfully.
    pub fn system_available(&self) -> bool {
        self.system_available.load(Ordering::Acquire)
    }

    /// Returns whether the default microphone endpoint initialized successfully.
    pub fn mic_available(&self) -> bool {
        self.mic_available.load(Ordering::Acquire)
    }

    /// Unified sample rate of captured tracks (`48_000` Hz).
    pub const fn sample_rate(&self) -> u32 {
        TARGET_SAMPLE_RATE
    }

    /// Stop capture threads cleanly and return `(system_pcm, mic_pcm, sample_rate)`.
    pub fn stop(mut self) -> (Vec<f32>, Vec<f32>, u32) {
        self.stop_flag.store(true, Ordering::Release);
        let sys = self
            .system_thread
            .take()
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        let mic = self
            .mic_thread
            .take()
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        (sys, mic, TARGET_SAMPLE_RATE)
    }
}

impl Drop for WasapiAudioCapture {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(h) = self.system_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.mic_thread.take() {
            let _ = h.join();
        }
    }
}

/// Smooth C1-continuous soft-clipper: unity gain within `[-0.8, 0.8]`, smooth `tanh` knee
/// asymptotically saturating inside `(-1.0, 1.0)` above `0.8`.
#[inline]
fn soft_clip(x: f32) -> f32 {
    let ax = x.abs();
    if ax <= 0.8 {
        x
    } else {
        let excess = (ax - 0.8) / 0.2;
        x.signum() * (0.8 + 0.2 * excess.tanh())
    }
}

/// Non-destructively mix independent system and microphone stereo `f32` PCM tracks honoring
/// `system_volume` (`0.0..=2.0`), `mic_volume` (`0.0..=2.0`), `system_muted`, and `mic_muted`,
/// with soft-clipping prevention.
pub fn mix_audio_tracks(system_pcm: &[f32], mic_pcm: &[f32], mix: &AudioMixConfig) -> Vec<f32> {
    let len = system_pcm.len().max(mic_pcm.len());
    if len == 0 {
        return Vec::new();
    }

    let sys_gain = if mix.system_muted {
        0.0
    } else {
        mix.system_volume.clamp(0.0, 2.0)
    };
    let mic_gain = if mix.mic_muted {
        0.0
    } else {
        mix.mic_volume.clamp(0.0, 2.0)
    };

    let mut mixed = Vec::with_capacity(len);
    for i in 0..len {
        let s = system_pcm.get(i).copied().unwrap_or(0.0) * sys_gain;
        let m = mic_pcm.get(i).copied().unwrap_or(0.0) * mic_gain;
        mixed.push(soft_clip(s + m));
    }
    mixed
}

/// Trim and time-scale interleaved stereo `f32` audio (`48 kHz`) to match `[PRO]` timeline trim
/// (`start_ms..end_ms`) and playback speed (`0.2x..=2.0x`).
pub(crate) fn slice_and_speed_audio(
    interleaved_stereo: &[f32],
    sample_rate: u32,
    start_ms: u64,
    end_ms: Option<u64>,
    speed: f32,
) -> Vec<f32> {
    let total_frames = interleaved_stereo.len() / 2;
    if total_frames == 0 || sample_rate == 0 {
        return Vec::new();
    }

    let start_frame = ((start_ms as f64 / 1000.0) * (sample_rate as f64)).round() as usize;
    let end_frame = match end_ms {
        Some(em) => (((em as f64 / 1000.0) * (sample_rate as f64)).round() as usize).min(total_frames),
        None => total_frames,
    };
    if start_frame >= end_frame || start_frame >= total_frames {
        return Vec::new();
    }

    let slice = &interleaved_stereo[start_frame * 2..end_frame * 2];
    let speed = speed.clamp(0.2, 2.0);
    if (speed - 1.0).abs() < 1e-4 {
        return slice.to_vec();
    }

    let src_frames = slice.len() / 2;
    let dst_frames = ((src_frames as f64) / (speed as f64)).round().max(1.0) as usize;
    let mut out = Vec::with_capacity(dst_frames * 2);

    for i in 0..dst_frames {
        let src_pos = (i as f64) * (speed as f64);
        let idx0 = (src_pos.floor() as usize).min(src_frames - 1);
        let idx1 = (idx0 + 1).min(src_frames - 1);
        let frac = (src_pos - (idx0 as f64)) as f32;

        let l = slice[idx0 * 2] + (slice[idx1 * 2] - slice[idx0 * 2]) * frac;
        let r = slice[idx0 * 2 + 1] + (slice[idx1 * 2 + 1] - slice[idx0 * 2 + 1]) * frac;
        out.push(l);
        out.push(r);
    }
    out
}
