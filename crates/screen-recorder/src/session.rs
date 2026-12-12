//! Recording Session orchestrator (`Normal` crash-recoverable spool mode & `QuickDirectMp4`
//! streaming mode), Pause/Resume gap exclusion, live annotation overlay, dual-track WASAPI audio,
//! transient input hooks, dual webcam PiP, and non-destructive `RecordedClip::export` supporting
//! `[PRO]` Timeline Trim, `0.2x–2.0x` Speed, Spatial Crop, Audio Mix, HUD Overlays, and
//! MP4 / GIF / Animated WebP / APNG export.

use crate::audio_wasapi::{
    mix_audio_tracks, slice_and_speed_audio, WasapiAudioCapture, TARGET_SAMPLE_RATE,
};
use crate::draw::blend_pixel;
use crate::error::RecorderError;
use crate::gif_enc::encode_gif_frames;
use crate::manifest_io::{
    parse_events_json, parse_manifest_json, read_indexed_spool_frame, read_webcam_spool_record,
    scan_spool_frame_index, scan_webcam_spool_index, serialize_events_json,
    serialize_manifest_json, write_json_atomic, write_webcam_spool_record, SpoolFrameEntry,
    SPOOL_FRAME_HEADER_LEN, SPOOL_MAGIC, WEBCAM_SPOOL_FILENAME, WEBCAM_SPOOL_MAGIC,
};
use crate::mp4_mf::{recommended_mp4_bitrate, Mp4SinkEncoder};
use crate::rec_hud::{
    composite_recording_frame, FrameCompositeParams, InputEventHook, WebcamCapture,
};
use crate::webp_apng::{encode_animated_webp_frames, encode_apng_frames};
use core_types::{
    BgraFrame, CrashRecoveryManifest, KeyOverlayStyle, MouseOverlayStyle, ProgressOverlayStyle,
    RecordedInputEvent, RecordingExportOptions, RecordingFormat, RecordingMode,
    RecordingSessionConfig, RgbaColor, RgbaFrame, WebcamOverlayConfig,
};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const MANIFEST_FILENAME: &str = "manifest.json";
const EVENTS_FILENAME: &str = "events.json";
const SYS_AUDIO_FILENAME: &str = "system_48k_f32.pcm";
const MIC_AUDIO_FILENAME: &str = "mic_48k_f32.pcm";

static SESSION_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Callback invoked on every pushed video frame (in RGBA8 space) to draw live annotations while
/// recording (`边录边标注`).
pub type LiveAnnotationCallback = Box<dyn FnMut(&mut [u8], u32, u32, u64) + Send>;

enum SessionWriter {
    /// Normal mode: append-only binary frame spool with live O(1) offset index and optional
    /// non-destructive webcam PiP sidecar spool for crash-recoverable playback & export.
    Spool {
        path: PathBuf,
        writer: BufWriter<File>,
        next_offset: u64,
        frame_index: Vec<SpoolFrameEntry>,
        webcam_path: Option<PathBuf>,
        webcam_writer: Option<BufWriter<File>>,
        webcam_next_offset: u64,
        webcam_offsets: HashMap<usize, u64>,
    },
    /// Quick Direct MP4 mode: streams straight into Media Foundation `IMFSinkWriter`.
    QuickMp4 {
        out_path: PathBuf,
        encoder: Option<Mp4SinkEncoder>,
        last_frame: Option<(Vec<u8>, u64)>,
    },
}

/// Active screen recording session supporting both Normal (crash-recoverable spool) and Quick
/// Direct MP4 modes, Pause/Resume, live annotation compositing, dual-track WASAPI audio,
/// `[PRO]` transient mouse/keystroke recording, and `[PRO]` dual webcam PiP.
pub struct RecordingSession {
    config: RecordingSessionConfig,
    session_id: String,
    created_at_ms: i64,
    session_dir: PathBuf,
    writer: SessionWriter,
    audio_capture: Option<WasapiAudioCapture>,
    input_hook: Option<InputEventHook>,
    webcam_capture: Option<WebcamCapture>,
    webcam_overrides: Vec<(WebcamOverlayConfig, RgbaFrame)>,
    live_annotation_overlay: Option<RgbaFrame>,
    live_annotation_callback: Option<LiveAnnotationCallback>,
    manual_events: Vec<RecordedInputEvent>,
    started_at: Instant,
    paused: bool,
    pause_started: Option<Instant>,
    paused_total_ms: u64,
    frame_count: u64,
    last_frame_ts_ms: u64,
    first_frame_ts_ms: Option<u64>,
}

impl RecordingSession {
    /// Start a new recording session in `config.mode` (`Normal` or `QuickDirectMp4`), placing
    /// crash-recovery spools and `manifest.json` inside `recovery_dir`.
    pub fn start(
        config: RecordingSessionConfig,
        recovery_dir: PathBuf,
    ) -> Result<Self, RecorderError> {
        let created_at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let seq = SESSION_COUNTER.fetch_add(1, Ordering::Relaxed);
        let session_id = format!("rec_{created_at_ms}_{seq}");
        let session_dir = recovery_dir.join(&session_id);
        std::fs::create_dir_all(&session_dir)?;

        let writer = match config.mode {
            RecordingMode::Normal => {
                let spool_path = session_dir.join("frames_000.spool");
                let mut file = OpenOptions::new()
                    .create(true)
                    .write(true)
                    .truncate(true)
                    .open(&spool_path)?;
                file.write_all(SPOOL_MAGIC)?;
                file.flush()?;
                SessionWriter::Spool {
                    path: spool_path,
                    writer: BufWriter::with_capacity(256 * 1024, file),
                    next_offset: SPOOL_MAGIC.len() as u64,
                    frame_index: Vec::with_capacity(256),
                    webcam_path: None,
                    webcam_writer: None,
                    webcam_next_offset: 0,
                    webcam_offsets: HashMap::new(),
                }
            }
            RecordingMode::QuickDirectMp4 => {
                let out_path = session_dir.join("quick_recording.mp4");
                SessionWriter::QuickMp4 {
                    out_path,
                    encoder: None,
                    last_frame: None,
                }
            }
        };

        Self::start_with_writer(config, session_id, created_at_ms, session_dir, writer)
    }

    /// Start a Quick Direct MP4 session streaming directly to a caller-chosen `.mp4` path.
    pub fn start_quick_mp4(
        mut config: RecordingSessionConfig,
        out_mp4_path: PathBuf,
    ) -> Result<Self, RecorderError> {
        config.mode = RecordingMode::QuickDirectMp4;
        let created_at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let seq = SESSION_COUNTER.fetch_add(1, Ordering::Relaxed);
        let session_id = format!("quick_{created_at_ms}_{seq}");
        let session_dir = out_mp4_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        if !session_dir.as_os_str().is_empty() {
            std::fs::create_dir_all(&session_dir)?;
        }

        let writer = SessionWriter::QuickMp4 {
            out_path: out_mp4_path,
            encoder: None,
            last_frame: None,
        };
        Self::start_with_writer(config, session_id, created_at_ms, session_dir, writer)
    }

    fn start_with_writer(
        config: RecordingSessionConfig,
        session_id: String,
        created_at_ms: i64,
        session_dir: PathBuf,
        writer: SessionWriter,
    ) -> Result<Self, RecorderError> {
        let audio_capture =
            if config.audio.record_system_audio || config.audio.record_microphone {
                match WasapiAudioCapture::start(config.audio) {
                    Ok(cap) => Some(cap),
                    Err(e) => {
                        tracing::warn!("Audio capture unavailable ({e}); continuing video-only");
                        None
                    }
                }
            } else {
                None
            };

        let input_hook = if config.mode == RecordingMode::Normal
            && (config.record_mouse_events || config.record_key_events)
        {
            match InputEventHook::start(config.record_mouse_events, config.record_key_events) {
                Ok(hook) => Some(hook),
                Err(e) => {
                    tracing::warn!("Input event hook unavailable ({e}); continuing without hook");
                    None
                }
            }
        } else {
            None
        };

        let webcam_capture = if config.webcams.iter().any(|w| w.enabled) {
            match WebcamCapture::start(&config.webcams) {
                Ok(cam) => Some(cam),
                Err(e) => {
                    tracing::warn!("Webcam capture unavailable ({e}); continuing without webcam");
                    None
                }
            }
        } else {
            None
        };

        let session = Self {
            config,
            session_id,
            created_at_ms,
            session_dir,
            writer,
            audio_capture,
            input_hook,
            webcam_capture,
            webcam_overrides: Vec::new(),
            live_annotation_overlay: None,
            live_annotation_callback: None,
            manual_events: Vec::new(),
            started_at: Instant::now(),
            paused: false,
            pause_started: None,
            paused_total_ms: 0,
            frame_count: 0,
            last_frame_ts_ms: 0,
            first_frame_ts_ms: None,
        };

        // Write initial crash-recovery manifest immediately in Normal mode.
        if session.config.mode == RecordingMode::Normal {
            session.persist_manifest(None, None, None)?;
        }

        Ok(session)
    }

    /// Pause recording (drops incoming video frames and excludes paused wall-clock gaps).
    pub fn pause(&mut self) {
        if !self.paused {
            self.paused = true;
            self.pause_started = Some(Instant::now());
            if let Some(ref audio) = self.audio_capture {
                audio.set_paused(true);
            }
            if let Some(ref hook) = self.input_hook {
                hook.pause();
            }
        }
    }

    /// Resume a paused recording session.
    pub fn resume(&mut self) {
        if self.paused {
            if let Some(ps) = self.pause_started.take() {
                self.paused_total_ms = self
                    .paused_total_ms
                    .saturating_add(ps.elapsed().as_millis() as u64);
            }
            self.paused = false;
            if let Some(ref audio) = self.audio_capture {
                audio.set_paused(false);
            }
            if let Some(ref hook) = self.input_hook {
                hook.resume();
            }
        }
    }

    /// Returns `true` when the session is currently paused.
    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// Active recorded wall-clock duration in milliseconds (excluding paused gaps).
    pub fn elapsed_ms(&self) -> u64 {
        let total = self.started_at.elapsed().as_millis() as u64;
        let current_pause = self
            .pause_started
            .map(|p| p.elapsed().as_millis() as u64)
            .unwrap_or(0);
        total.saturating_sub(self.paused_total_ms.saturating_add(current_pause))
    }

    /// Set or clear a static/dynamic RGBA8 live annotation buffer alpha-blended onto every
    /// incoming frame (`边录边标注`).
    pub fn set_live_annotation_overlay(&mut self, overlay: Option<RgbaFrame>) {
        self.live_annotation_overlay = overlay;
    }

    /// Register a callback invoked on each incoming frame (RGBA8) for live on-screen annotations.
    pub fn set_live_annotation_callback(&mut self, cb: Option<LiveAnnotationCallback>) {
        self.live_annotation_callback = cb;
    }

    /// Provide explicit webcam PiP frames (e.g., from an external source or unit test).
    pub fn set_webcam_frames_override(&mut self, frames: Vec<(WebcamOverlayConfig, RgbaFrame)>) {
        self.webcam_overrides = frames;
    }

    /// Non-blocking snapshot of the latest live webcam PiP frames (up to 2 cameras) for HUD
    /// preview or external inspection (`P0-10`).
    pub fn latest_webcam_frames(&self) -> Vec<(WebcamOverlayConfig, RgbaFrame)> {
        self.collect_live_webcams()
    }

    /// Update live webcam PiP configuration (position, shape, rotation, mirror, enabled) for camera
    /// slot `0` or `1` while recording.
    pub fn update_webcam_config(&mut self, slot: usize, config: WebcamOverlayConfig) -> bool {
        if let Some(ref mut cam) = self.webcam_capture {
            cam.update_slot_config(slot, config)
        } else {
            false
        }
    }

    /// Number of video frames accepted so far.
    pub fn recorded_frame_count(&self) -> u64 {
        self.frame_count
    }

    /// Push a captured video frame at raw monotonic wall-clock `timestamp_ms` since recording start
    /// (do **NOT** pass [`Self::elapsed_ms()`], which already excludes paused gaps).
    ///
    /// Accumulated pause durations are subtracted automatically and timestamps are enforced to be
    /// strictly increasing (`> prev_ts`) so downstream encoders (`IMFSinkWriter`) never receive
    /// duplicate PTS. Frames pushed while paused are ignored. Live annotations are composited in
    /// real time; webcam PiP overlays are stored non-destructively in `Normal` mode (toggleable in
    /// Playback & Export) and composited live in `QuickDirectMp4` mode.
    pub fn push_video_frame(
        &mut self,
        frame: BgraFrame,
        timestamp_ms: u64,
    ) -> Result<(), RecorderError> {
        if self.paused {
            return Ok(());
        }
        if frame.width == 0 || frame.height == 0 {
            return Err(RecorderError::InvalidState(
                "video frame must have non-zero dimensions".into(),
            ));
        }

        // Subtract accumulated paused gap and enforce strictly increasing timestamps so
        // IMFSinkWriter never receives duplicate PTS.
        let mut adjusted_ts = timestamp_ms.saturating_sub(self.paused_total_ms);
        if self.frame_count > 0 && adjusted_ts <= self.last_frame_ts_ms {
            adjusted_ts = self.last_frame_ts_ms + 1;
        }
        if self.first_frame_ts_ms.is_none() {
            self.first_frame_ts_ms = Some(adjusted_ts);
        }

        let live_webcams = self.collect_live_webcams();
        let is_quick_mp4 = matches!(self.writer, SessionWriter::QuickMp4 { .. });
        let bake_webcams_now = is_quick_mp4 && !live_webcams.is_empty();
        let has_live_fx = self.live_annotation_overlay.is_some()
            || self.live_annotation_callback.is_some()
            || bake_webcams_now;

        let final_bgra: BgraFrame = if has_live_fx {
            let mut rgba = frame.to_rgba();
            let w = rgba.width;
            let h = rgba.height;

            // In Quick Direct MP4 mode, composite live webcam PiP directly (no post-editor).
            if bake_webcams_now {
                let no_mouse = MouseOverlayStyle {
                    show_cursor: false,
                    show_left_click: false,
                    show_right_click: false,
                    show_middle_click: false,
                    show_wheel: false,
                    ..MouseOverlayStyle::default()
                };
                let no_keys = KeyOverlayStyle {
                    enabled: false,
                    ..KeyOverlayStyle::default()
                };
                let no_prog = ProgressOverlayStyle::default();
                let params = FrameCompositeParams {
                    capture_origin: self.config.region.origin(),
                    crop: None,
                    timestamp_ms: adjusted_ts,
                    export_elapsed_ms: adjusted_ts,
                    export_total_ms: adjusted_ts.max(1),
                    events: &[],
                    mouse_style: &no_mouse,
                    key_style: &no_keys,
                    progress_style: &no_prog,
                    webcams: &live_webcams,
                };
                rgba = composite_recording_frame(&rgba, &params);
            }

            // Composite live annotation overlay buffer and/or callback.
            if self.live_annotation_overlay.is_some() || self.live_annotation_callback.is_some() {
                let mut tight = crate::gif_enc::extract_tight_rgba(&rgba);
                if let Some(ref overlay) = self.live_annotation_overlay {
                    alpha_blit_overlay(&mut tight, w, h, overlay);
                }
                if let Some(ref mut cb) = self.live_annotation_callback {
                    cb(&mut tight, w, h, adjusted_ts);
                }
                if let Some(mut updated) = RgbaFrame::from_vec(w, h, w * 4, tight) {
                    updated.origin = rgba.origin;
                    updated.dpi_scale = rgba.dpi_scale;
                    updated.hdr_applied = rgba.hdr_applied;
                    rgba = updated;
                }
            }

            rgba.to_bgra()
        } else {
            frame
        };

        let tight_bgra = extract_tight_bgra(&final_bgra);
        let fps = self.config.fps.as_fps();
        let current_frame_idx = self.frame_count as usize;
        let session_dir = self.session_dir.clone();

        match &mut self.writer {
            SessionWriter::Spool {
                writer,
                next_offset,
                frame_index,
                webcam_path,
                webcam_writer,
                webcam_next_offset,
                webcam_offsets,
                ..
            } => {
                let record_offset = *next_offset;
                let payload_len = tight_bgra.len() as u32;
                // Record format: ts_ms(u64), w(u32), h(u32), ox(i32), oy(i32), len(u32), bgra bytes
                writer.write_all(&adjusted_ts.to_le_bytes())?;
                writer.write_all(&final_bgra.width.to_le_bytes())?;
                writer.write_all(&final_bgra.height.to_le_bytes())?;
                writer.write_all(&final_bgra.origin.x.to_le_bytes())?;
                writer.write_all(&final_bgra.origin.y.to_le_bytes())?;
                writer.write_all(&payload_len.to_le_bytes())?;
                writer.write_all(&tight_bgra)?;

                frame_index.push(SpoolFrameEntry {
                    chunk_index: 0,
                    byte_offset: record_offset,
                    timestamp_ms: adjusted_ts,
                    width: final_bgra.width,
                    height: final_bgra.height,
                    origin_x: final_bgra.origin.x,
                    origin_y: final_bgra.origin.y,
                    payload_len,
                });
                *next_offset = record_offset
                    .saturating_add(SPOOL_FRAME_HEADER_LEN)
                    .saturating_add(payload_len as u64);

                // Persist non-destructive webcam PiP frame(s) in optional sidecar spool so playback
                // & export can toggle `show_webcam_overlay` on/off with O(1) seek!
                if !live_webcams.is_empty() {
                    if webcam_writer.is_none() {
                        let wc_path = session_dir.join(WEBCAM_SPOOL_FILENAME);
                        let mut wc_file = OpenOptions::new()
                            .create(true)
                            .write(true)
                            .truncate(true)
                            .open(&wc_path)?;
                        wc_file.write_all(WEBCAM_SPOOL_MAGIC)?;
                        wc_file.flush()?;
                        *webcam_path = Some(wc_path);
                        *webcam_writer = Some(BufWriter::with_capacity(64 * 1024, wc_file));
                        *webcam_next_offset = WEBCAM_SPOOL_MAGIC.len() as u64;
                    }
                    if let Some(wc_w) = webcam_writer.as_mut() {
                        let compact: Vec<(WebcamOverlayConfig, RgbaFrame)> = live_webcams
                            .iter()
                            .take(2)
                            .map(|(cfg, f)| (cfg.clone(), compact_webcam_frame(cfg, f)))
                            .collect();
                        let wc_off = *webcam_next_offset;
                        let written = write_webcam_spool_record(wc_w, current_frame_idx, &compact)?;
                        webcam_offsets.insert(current_frame_idx, wc_off);
                        *webcam_next_offset = wc_off.saturating_add(written);
                    }
                }

                self.frame_count += 1;
                self.last_frame_ts_ms = adjusted_ts;

                // Flush on first frame and every 10 frames so sudden crashes preserve recorded data.
                if self.frame_count == 1 || self.frame_count % 10 == 0 {
                    writer.flush()?;
                    if let Some(wc_w) = webcam_writer.as_mut() {
                        let _ = wc_w.flush();
                    }
                    let _ = self.persist_manifest(None, None, None);
                }
            }
            SessionWriter::QuickMp4 {
                out_path,
                encoder,
                last_frame,
            } => {
                if encoder.is_none() {
                    let bitrate = recommended_mp4_bitrate(
                        final_bgra.width,
                        final_bgra.height,
                        fps,
                        self.config.quick_quality,
                    );
                    let with_audio = self.audio_capture.is_some();
                    let enc = Mp4SinkEncoder::create(
                        out_path,
                        final_bgra.width,
                        final_bgra.height,
                        fps,
                        bitrate,
                        self.config.use_hardware_encoder,
                        with_audio,
                    )?;
                    *encoder = Some(enc);
                }

                // Write previous buffered frame now that we know its exact duration to `adjusted_ts`.
                let base_ts = self.first_frame_ts_ms.unwrap_or(0);
                if let Some((prev_bytes, prev_ts)) = last_frame.take() {
                    let rel_ts = prev_ts.saturating_sub(base_ts);
                    let dur_ms = adjusted_ts.saturating_sub(prev_ts).max(1);
                    if let Some(enc) = encoder.as_mut() {
                        enc.write_video_frame_bgra(
                            &prev_bytes,
                            (rel_ts as i64) * 10_000,
                            (dur_ms as i64) * 10_000,
                        )?;
                    }
                }
                *last_frame = Some((tight_bgra, adjusted_ts));

                self.frame_count += 1;
                self.last_frame_ts_ms = adjusted_ts;
            }
        }

        Ok(())
    }

    /// Manually record an input event whose `ev.timestamp_ms` is in raw monotonic wall-clock
    /// milliseconds since recording start (do **NOT** pass [`Self::elapsed_ms()`]); accumulated
    /// pause durations are subtracted automatically.
    pub fn push_input_event(&mut self, mut ev: RecordedInputEvent) {
        if self.paused {
            return;
        }
        ev.timestamp_ms = ev.timestamp_ms.saturating_sub(self.paused_total_ms);
        self.manual_events.push(ev);
    }

    /// Stop recording, flush & finalize spool/audio/events (or Direct MP4), tear down hooks,
    /// WASAPI capture, and webcams immediately, and return a [`RecordedClip`] ready for playback
    /// and non-destructive export.
    pub fn stop_to_playback(mut self) -> Result<RecordedClip, RecorderError> {
        // 1. Immediately stop transient OS capture hooks & webcams (zero idle footprint).
        if let Some(cam) = self.webcam_capture.take() {
            cam.stop();
        }
        let mut events = if let Some(hook) = self.input_hook.take() {
            hook.stop()
        } else {
            Vec::new()
        };
        events.append(&mut self.manual_events);
        events.sort_by_key(|e| e.timestamp_ms);

        // 2. Stop WASAPI audio capture and collect dual tracks.
        let (sys_pcm, mic_pcm, _sample_rate) = if let Some(audio) = self.audio_capture.take() {
            audio.stop()
        } else {
            (Vec::new(), Vec::new(), TARGET_SAMPLE_RATE)
        };

        // 3. Finalize video spool or Quick Direct MP4 stream.
        let fps = self.config.fps.as_fps();
        let default_frame_ms = (1000 / u64::from(fps.max(1))).max(1);
        let duration_ms = match self.first_frame_ts_ms {
            Some(first) if self.frame_count > 0 => {
                self.last_frame_ts_ms.saturating_sub(first) + default_frame_ms
            }
            _ => 0,
        };

        let (
            video_chunk_paths,
            system_audio_path,
            mic_audio_path,
            input_events_path,
            frame_index,
            webcam_spool_path,
            webcam_offsets,
        ) = match self.writer {
            SessionWriter::Spool {
                path,
                mut writer,
                frame_index,
                webcam_path,
                mut webcam_writer,
                webcam_offsets,
                ..
            } => {
                writer.flush()?;
                drop(writer);
                if let Some(mut wc_w) = webcam_writer.take() {
                    wc_w.flush()?;
                }

                let sys_path = if !sys_pcm.is_empty() {
                    let p = self.session_dir.join(SYS_AUDIO_FILENAME);
                    write_f32_pcm_file(&p, &sys_pcm)?;
                    Some(p)
                } else {
                    None
                };
                let mic_path = if !mic_pcm.is_empty() {
                    let p = self.session_dir.join(MIC_AUDIO_FILENAME);
                    write_f32_pcm_file(&p, &mic_pcm)?;
                    Some(p)
                } else {
                    None
                };
                let ev_path = if !events.is_empty() {
                    let p = self.session_dir.join(EVENTS_FILENAME);
                    write_json_atomic(&p, &serialize_events_json(&events))?;
                    Some(p)
                } else {
                    None
                };

                (
                    vec![path],
                    sys_path,
                    mic_path,
                    ev_path,
                    frame_index,
                    webcam_path,
                    webcam_offsets,
                )
            }
            SessionWriter::QuickMp4 {
                out_path,
                mut encoder,
                last_frame,
            } => {
                let base_ts = self.first_frame_ts_ms.unwrap_or(0);
                if let (Some(enc), Some((bytes, ts))) = (encoder.as_mut(), last_frame) {
                    let rel_ts = ts.saturating_sub(base_ts);
                    enc.write_video_frame_bgra(
                        &bytes,
                        (rel_ts as i64) * 10_000,
                        (default_frame_ms as i64) * 10_000,
                    )?;
                }
                if let Some(mut enc) = encoder {
                    let mixed = mix_audio_tracks(&sys_pcm, &mic_pcm, &self.config.audio);
                    if !mixed.is_empty() {
                        let _ = enc.write_audio_pcm_f32(&mixed, 0);
                    }
                    enc.finish()?;
                }
                (
                    vec![out_path],
                    None,
                    None,
                    None,
                    Vec::new(),
                    None,
                    HashMap::new(),
                )
            }
        };

        let manifest = CrashRecoveryManifest {
            session_id: self.session_id.clone(),
            created_at_ms: self.created_at_ms,
            region: self.config.region,
            fps,
            frame_count: self.frame_count,
            duration_ms,
            temp_dir: self.session_dir.clone(),
            video_chunk_paths,
            system_audio_path,
            mic_audio_path,
            input_events_path,
        };

        if self.config.mode == RecordingMode::Normal {
            let manifest_path = self.session_dir.join(MANIFEST_FILENAME);
            write_json_atomic(&manifest_path, &serialize_manifest_json(&manifest))?;
        }

        Ok(RecordedClip {
            manifest,
            events,
            frame_index,
            webcam_spool_path,
            webcam_offsets,
            cached_spool: Mutex::new(None),
            cached_webcam_spool: Mutex::new(None),
        })
    }

    /// Discover unfinished or unexported recording manifests left on disk after an unexpected crash.
    pub fn recover_crashed_sessions(recovery_root: &Path) -> Vec<CrashRecoveryManifest> {
        let mut recovered = Vec::new();
        if !recovery_root.exists() {
            return recovered;
        }

        // Check direct manifest in recovery_root.
        let direct = recovery_root.join(MANIFEST_FILENAME);
        if direct.is_file() {
            if let Some(m) = try_load_recoverable_manifest(&direct) {
                recovered.push(m);
            }
        }

        // Check immediate session subdirectories under recovery_root.
        if let Ok(entries) = std::fs::read_dir(recovery_root) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    let manifest_path = path.join(MANIFEST_FILENAME);
                    if manifest_path.is_file() {
                        if let Some(m) = try_load_recoverable_manifest(&manifest_path) {
                            recovered.push(m);
                        }
                    }
                }
            }
        }

        recovered.sort_by(|a, b| b.created_at_ms.cmp(&a.created_at_ms));
        recovered
    }

    fn collect_live_webcams(&self) -> Vec<(WebcamOverlayConfig, RgbaFrame)> {
        let mut out = Vec::new();
        if let Some(ref cam) = self.webcam_capture {
            out.extend(cam.try_latest_frames());
        }
        if !self.webcam_overrides.is_empty() {
            for item in &self.webcam_overrides {
                if out.len() < 2 {
                    out.push(item.clone());
                }
            }
        }
        out
    }

    fn persist_manifest(
        &self,
        sys_audio: Option<PathBuf>,
        mic_audio: Option<PathBuf>,
        events_path: Option<PathBuf>,
    ) -> Result<(), RecorderError> {
        let fps = self.config.fps.as_fps();
        let default_frame_ms = (1000 / u64::from(fps.max(1))).max(1);
        let duration_ms = match self.first_frame_ts_ms {
            Some(first) if self.frame_count > 0 => {
                self.last_frame_ts_ms.saturating_sub(first) + default_frame_ms
            }
            _ => 0,
        };
        let chunks = match &self.writer {
            SessionWriter::Spool { path, .. } => vec![path.clone()],
            SessionWriter::QuickMp4 { out_path, .. } => vec![out_path.clone()],
        };
        let manifest = CrashRecoveryManifest {
            session_id: self.session_id.clone(),
            created_at_ms: self.created_at_ms,
            region: self.config.region,
            fps,
            frame_count: self.frame_count,
            duration_ms,
            temp_dir: self.session_dir.clone(),
            video_chunk_paths: chunks,
            system_audio_path: sys_audio,
            mic_audio_path: mic_audio,
            input_events_path: events_path,
        };
        let manifest_path = self.session_dir.join(MANIFEST_FILENAME);
        write_json_atomic(&manifest_path, &serialize_manifest_json(&manifest))
    }
}

fn try_load_recoverable_manifest(manifest_path: &Path) -> Option<CrashRecoveryManifest> {
    let text = std::fs::read_to_string(manifest_path).ok()?;
    let mut manifest = parse_manifest_json(&text).ok()?;
    let has_chunk = manifest.video_chunk_paths.iter().any(|p| p.is_file());
    if !has_chunk {
        return None;
    }
    // Scan spool headers only (zero pixel allocation) so crash recovery reports accurate
    // frame_count & duration_ms even if the process crashed between checkpoints.
    if let Ok(index) = scan_spool_frame_index(&manifest.video_chunk_paths) {
        if index.is_empty() && manifest.frame_count == 0 {
            return None;
        }
        if !index.is_empty() && (manifest.frame_count == 0 || (index.len() as u64) > manifest.frame_count) {
            let first = index.first().map(|e| e.timestamp_ms).unwrap_or(0);
            let last = index.last().map(|e| e.timestamp_ms).unwrap_or(first);
            let default_ms = (1000 / u64::from(manifest.fps.max(1))).max(1);
            manifest.frame_count = index.len() as u64;
            manifest.duration_ms = last.saturating_sub(first) + default_ms;
        }
    }
    Some(manifest)
}

/// Completed or crash-recovered recording clip supporting O(1) seekable playback scrubbing,
/// live-composited preview rendering, and non-destructive multi-format export
/// (`MP4` / `GIF` / `Animated WebP` / `APNG`).
pub struct RecordedClip {
    pub manifest: CrashRecoveryManifest,
    pub events: Vec<RecordedInputEvent>,
    frame_index: Vec<SpoolFrameEntry>,
    webcam_spool_path: Option<PathBuf>,
    webcam_offsets: HashMap<usize, u64>,
    cached_spool: Mutex<Option<(usize, File)>>,
    cached_webcam_spool: Mutex<Option<File>>,
}

impl RecordedClip {
    /// Reopen a [`RecordedClip`] from a discovered [`CrashRecoveryManifest`], scanning ONLY the
    /// 28-byte frame headers once to build an O(1) random-access index without allocating pixel
    /// buffers.
    pub fn from_recovery_manifest(mut manifest: CrashRecoveryManifest) -> Result<Self, RecorderError> {
        let events = if let Some(ref ev_path) = manifest.input_events_path {
            if ev_path.is_file() {
                let text = std::fs::read_to_string(ev_path)?;
                parse_events_json(&text).unwrap_or_default()
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };

        let frame_index = scan_spool_frame_index(&manifest.video_chunk_paths)?;
        if !frame_index.is_empty() {
            manifest.frame_count = frame_index.len() as u64;
            let first = frame_index[0].timestamp_ms;
            let last = frame_index.last().map(|e| e.timestamp_ms).unwrap_or(first);
            let default_ms = (1000 / u64::from(manifest.fps.max(1))).max(1);
            manifest.duration_ms = last.saturating_sub(first) + default_ms;
        }

        let wc_candidate = manifest.temp_dir.join(WEBCAM_SPOOL_FILENAME);
        let (webcam_spool_path, webcam_offsets) = if wc_candidate.is_file() {
            let offsets = scan_webcam_spool_index(&wc_candidate).unwrap_or_default();
            if offsets.is_empty() {
                (None, offsets)
            } else {
                (Some(wc_candidate), offsets)
            }
        } else {
            (None, HashMap::new())
        };

        Ok(Self {
            manifest,
            events,
            frame_index,
            webcam_spool_path,
            webcam_offsets,
            cached_spool: Mutex::new(None),
            cached_webcam_spool: Mutex::new(None),
        })
    }

    /// Compact per-frame index `(byte_offset, timestamp_ms, width, height)` for O(1) seeking.
    pub fn frame_index(&self) -> Vec<(u64, u64, u32, u32)> {
        self.frame_index
            .iter()
            .map(|e| (e.byte_offset, e.timestamp_ms, e.width, e.height))
            .collect()
    }

    /// Total number of indexed spooled frames (falls back to `manifest.frame_count` for Direct MP4).
    pub fn frame_count(&self) -> usize {
        if !self.frame_index.is_empty() {
            self.frame_index.len()
        } else {
            self.manifest.frame_count as usize
        }
    }

    /// Timestamp in milliseconds of frame `index` (if indexed).
    pub fn frame_timestamp_ms(&self, index: usize) -> Option<u64> {
        self.frame_index.get(index).map(|e| e.timestamp_ms)
    }

    /// Binary-search the closest frame index for a relative timeline offset (`rel_ms` from frame 0).
    pub fn index_for_timestamp_ms(&self, rel_ms: u64) -> Option<usize> {
        let first_ts = self.frame_index.first()?.timestamp_ms;
        let target = first_ts.saturating_add(rel_ms);
        match self
            .frame_index
            .binary_search_by_key(&target, |e| e.timestamp_ms)
        {
            Ok(i) => Some(i),
            Err(0) => Some(0),
            Err(i) if i >= self.frame_index.len() => Some(self.frame_index.len() - 1),
            Err(i) => {
                let d_prev = target.saturating_sub(self.frame_index[i - 1].timestamp_ms);
                let d_next = self.frame_index[i].timestamp_ms.saturating_sub(target);
                Some(if d_prev <= d_next { i - 1 } else { i })
            }
        }
    }

    /// Returns `true` if this clip recorded non-destructive webcam PiP overlay frames.
    pub fn has_webcam_overlays(&self) -> bool {
        !self.webcam_offsets.is_empty()
    }

    fn read_frame_bgra(&self, index: usize) -> Result<Option<(u64, BgraFrame)>, RecorderError> {
        let Some(&entry) = self.frame_index.get(index) else {
            return Ok(None);
        };
        let chunk_path = self
            .manifest
            .video_chunk_paths
            .get(entry.chunk_index)
            .ok_or_else(|| {
                RecorderError::InvalidState(format!(
                    "spool chunk index {} missing",
                    entry.chunk_index
                ))
            })?;

        let mut guard = self.cached_spool.lock();
        let needs_open = match guard.as_ref() {
            Some((cached_idx, _)) => *cached_idx != entry.chunk_index,
            None => true,
        };
        if needs_open {
            let file = File::open(chunk_path)?;
            *guard = Some((entry.chunk_index, file));
        }
        let (_, file) = guard.as_mut().expect("cached spool opened");
        let frame = read_indexed_spool_frame(file, &entry)?;
        Ok(Some((entry.timestamp_ms, frame)))
    }

    fn read_webcam_frames(&self, index: usize) -> Vec<(WebcamOverlayConfig, RgbaFrame)> {
        let Some(&offset) = self.webcam_offsets.get(&index) else {
            return Vec::new();
        };
        let Some(ref wc_path) = self.webcam_spool_path else {
            return Vec::new();
        };
        let mut guard = self.cached_webcam_spool.lock();
        if guard.is_none() {
            match File::open(wc_path) {
                Ok(f) => *guard = Some(f),
                Err(_) => return Vec::new(),
            }
        }
        if let Some(file) = guard.as_mut() {
            read_webcam_spool_record(file, offset).unwrap_or_default()
        } else {
            Vec::new()
        }
    }

    /// Read a single spooled frame by 0-based index via **O(1)** direct seek (`SeekFrom::Start`),
    /// reading ONLY that frame's bytes (never loads the entire spool file into RAM — fixes `P0-11`).
    pub fn read_frame(&self, index: usize) -> Result<Option<(u64, RgbaFrame)>, RecorderError> {
        Ok(self
            .read_frame_bgra(index)?
            .map(|(ts, bgra)| (ts, bgra.to_rgba())))
    }

    /// Read a single frame via **O(1)** seek and composite all non-destructive playback/export
    /// overlays (spatial crop, webcam PiP when `options.show_webcam_overlay`, mouse cursor/ripples,
    /// keystroke pills, and progress bar / countdown) so the Playback Window renders live previews
    /// at 24–60 FPS with tiny RAM (`P0-11` / `P1-07`).
    pub fn read_frame_composited(
        &self,
        index: usize,
        options: &RecordingExportOptions,
    ) -> Result<RgbaFrame, RecorderError> {
        let Some((ts_ms, bgra)) = self.read_frame_bgra(index)? else {
            return Err(RecorderError::InvalidState(format!(
                "frame index {index} out of bounds (len={})",
                self.frame_index.len()
            )));
        };

        let fps = self.manifest.fps.clamp(1, 120);
        let default_frame_ms = (1000 / u64::from(fps)).max(1);
        let clip_first_ts = self
            .frame_index
            .first()
            .map(|e| e.timestamp_ms)
            .unwrap_or(ts_ms);
        let clip_last_ts = self
            .frame_index
            .last()
            .map(|e| e.timestamp_ms)
            .unwrap_or(ts_ms);

        let (trim_start_abs, trim_end_abs) = match options.trim {
            Some(trim) if trim.is_valid() => (
                clip_first_ts.saturating_add(trim.start_ms),
                clip_first_ts.saturating_add(trim.end_ms),
            ),
            _ => (clip_first_ts, clip_last_ts.saturating_add(default_frame_ms)),
        };

        let speed = options.speed.factor().clamp(0.2, 2.0);
        let span_ms = trim_end_abs
            .saturating_sub(trim_start_abs)
            .max(default_frame_ms);
        let export_total_ms = ((span_ms as f64) / (speed as f64)).round().max(1.0) as u64;
        let rel_ms = ts_ms.saturating_sub(trim_start_abs);
        let export_elapsed_ms = (((rel_ms as f64) / (speed as f64)).round() as u64)
            .min(export_total_ms);

        let webcams = if options.show_webcam_overlay {
            self.read_webcam_frames(index)
        } else {
            Vec::new()
        };

        let rgba_base = bgra.to_rgba();
        let params = FrameCompositeParams {
            capture_origin: self.manifest.region.origin(),
            crop: options.crop,
            timestamp_ms: ts_ms,
            export_elapsed_ms,
            export_total_ms,
            events: &self.events,
            mouse_style: &options.mouse_overlay,
            key_style: &options.key_overlay,
            progress_style: &options.progress_overlay,
            webcams: &webcams,
        };
        Ok(composite_recording_frame(&rgba_base, &params))
    }

    /// Delete the temporary recovery spool directory once the user has saved or discarded the clip.
    pub fn cleanup_spool(&self) -> Result<(), RecorderError> {
        // Close any cached Windows file handles before removing the spool directory.
        *self.cached_spool.lock() = None;
        *self.cached_webcam_spool.lock() = None;
        if self.manifest.temp_dir.exists() {
            std::fs::remove_dir_all(&self.manifest.temp_dir)?;
        }
        Ok(())
    }

    /// Non-destructively apply `[PRO]` Timeline Trim, `0.2x–2.0x` Playback Speed, Spatial Crop,
    /// Dual-Track Audio Mix, Webcam PiP, Mouse/Keystroke/Progress HUD Overlays, and encode to
    /// `out_path` in the requested format (`Mp4`, `Gif`, `Webp`, or `Apng`).
    pub fn export(
        &self,
        out_path: &Path,
        options: &RecordingExportOptions,
    ) -> Result<(), RecorderError> {
        if let Some(parent) = out_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }

        // Fast-path for Quick Direct MP4 clips exported directly as MP4.
        if self.manifest.video_chunk_paths.len() == 1
            && self.manifest.video_chunk_paths[0]
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("mp4"))
                .unwrap_or(false)
        {
            if options.format == RecordingFormat::Mp4 {
                if self.manifest.video_chunk_paths[0] != out_path {
                    std::fs::copy(&self.manifest.video_chunk_paths[0], out_path)?;
                }
                return Ok(());
            }
            return Err(RecorderError::InvalidState(
                "Quick Direct MP4 recordings can only be exported as MP4".into(),
            ));
        }

        // 1. Validate indexed spooled frames (zero pixel reads yet!).
        if self.frame_index.is_empty() {
            return Err(RecorderError::InvalidState(
                "recording clip contains zero frames".into(),
            ));
        }

        let fps = self.manifest.fps.clamp(1, 120);
        let default_frame_ms = (1000 / u64::from(fps)).max(1);
        let clip_first_ts = self.frame_index[0].timestamp_ms;

        // 2. Apply [PRO] Timeline Trim (`TrimRange` in relative clip ms) purely on metadata.
        let (trim_start_abs, trim_end_abs) = match options.trim {
            Some(trim) if trim.is_valid() => (
                clip_first_ts.saturating_add(trim.start_ms),
                clip_first_ts.saturating_add(trim.end_ms),
            ),
            _ => {
                let last_ts = self
                    .frame_index
                    .last()
                    .map(|e| e.timestamp_ms)
                    .unwrap_or(clip_first_ts);
                (clip_first_ts, last_ts.saturating_add(default_frame_ms))
            }
        };

        let mut trimmed_indices: Vec<(usize, u64)> = self
            .frame_index
            .iter()
            .enumerate()
            .filter_map(|(i, e)| {
                (e.timestamp_ms >= trim_start_abs && e.timestamp_ms <= trim_end_abs)
                    .then_some((i, e.timestamp_ms))
            })
            .collect();

        // Guarantee at least 1 frame if trim range falls strictly between two frame timestamps.
        if trimmed_indices.is_empty() {
            if let Some((idx, entry)) = self
                .frame_index
                .iter()
                .enumerate()
                .min_by_key(|(_, e)| e.timestamp_ms.abs_diff(trim_start_abs))
            {
                trimmed_indices.push((idx, entry.timestamp_ms));
            }
        }

        // 3. Apply Playback Speed (`0.2x..=2.0x`) timestamp scaling + frame resampling on metadata.
        let speed = options.speed.factor().clamp(0.2, 2.0);
        let first_kept_ts = trimmed_indices[0].1;
        let scaled_base_ms = first_kept_ts.min(trim_start_abs);

        let mut scaled_plan: Vec<(usize, u64, u64)> = Vec::with_capacity(trimmed_indices.len());
        let min_step_ms = match options.format {
            RecordingFormat::Gif => 16u64, // ~60fps cap for GIF
            _ => 8u64,
        };
        let last_idx = trimmed_indices.len().saturating_sub(1);
        let mut last_emitted_export_ts: Option<u64> = None;

        for (i, (frame_idx, orig_ts)) in trimmed_indices.into_iter().enumerate() {
            let rel_ms = orig_ts.saturating_sub(scaled_base_ms);
            let export_ts = ((rel_ms as f64) / (speed as f64)).round() as u64;

            // Resample: drop redundant dense frames when sped up, keeping first & last frames.
            if i > 0 && i < last_idx {
                if let Some(prev_ets) = last_emitted_export_ts {
                    if export_ts.saturating_sub(prev_ets) < min_step_ms {
                        continue;
                    }
                }
            }
            last_emitted_export_ts = Some(export_ts);
            scaled_plan.push((frame_idx, orig_ts, export_ts));
        }

        let scaled_default_dur_ms = ((default_frame_ms as f64) / (speed as f64))
            .round()
            .max(10.0) as u64;
        let export_total_ms = scaled_plan
            .last()
            .map(|(_, _, ets)| ets.saturating_add(scaled_default_dur_ms))
            .unwrap_or(scaled_default_dur_ms);

        // Compute per-frame display durations from consecutive scaled timestamps.
        let mut durations_ms: Vec<u64> = Vec::with_capacity(scaled_plan.len());
        for i in 0..scaled_plan.len() {
            let dur = if i + 1 < scaled_plan.len() {
                scaled_plan[i + 1].2.saturating_sub(scaled_plan[i].2).max(1)
            } else {
                scaled_default_dur_ms
            };
            durations_ms.push(dur);
        }

        let composite_plan_frame = |frame_idx: usize, orig_ts: u64, export_ts: u64| -> Result<RgbaFrame, RecorderError> {
            let (_, bgra) = self
                .read_frame_bgra(frame_idx)?
                .ok_or_else(|| RecorderError::InvalidState(format!("missing spool frame {frame_idx}")))?;
            let webcams = if options.show_webcam_overlay {
                self.read_webcam_frames(frame_idx)
            } else {
                Vec::new()
            };
            let rgba_base = bgra.to_rgba();
            let params = FrameCompositeParams {
                capture_origin: self.manifest.region.origin(),
                crop: options.crop,
                timestamp_ms: orig_ts,
                export_elapsed_ms: export_ts,
                export_total_ms,
                events: &self.events,
                mouse_style: &options.mouse_overlay,
                key_style: &options.key_overlay,
                progress_style: &options.progress_overlay,
                webcams: &webcams,
            };
            Ok(composite_recording_frame(&rgba_base, &params))
        };

        // 4. Encode to target format (streaming 1 frame at a time for MP4!).
        match options.format {
            RecordingFormat::Mp4 => {
                let (first_idx, first_orig_ts, first_export_ts) = scaled_plan[0];
                let first_frame = composite_plan_frame(first_idx, first_orig_ts, first_export_ts)?;
                let out_w = first_frame.width;
                let out_h = first_frame.height;
                let out_fps = ((fps as f32) * speed).round().clamp(1.0, 120.0) as u32;
                let bitrate = recommended_mp4_bitrate(out_w, out_h, out_fps, options.quality);

                // Mix & trim/speed-scale dual-track audio if recorded tracks exist.
                let sys_pcm = self
                    .manifest
                    .system_audio_path
                    .as_deref()
                    .and_then(|p| read_f32_pcm_file(p).ok())
                    .unwrap_or_default();
                let mic_pcm = self
                    .manifest
                    .mic_audio_path
                    .as_deref()
                    .and_then(|p| read_f32_pcm_file(p).ok())
                    .unwrap_or_default();
                let mixed_raw = mix_audio_tracks(&sys_pcm, &mic_pcm, &options.audio);
                let trim_rel_start = trim_start_abs.saturating_sub(clip_first_ts);
                let trim_rel_end = options.trim.filter(|t| t.is_valid()).map(|t| t.end_ms);
                let final_audio = slice_and_speed_audio(
                    &mixed_raw,
                    TARGET_SAMPLE_RATE,
                    trim_rel_start,
                    trim_rel_end,
                    speed,
                );
                let has_audio = !final_audio.is_empty();

                let mut encoder = Mp4SinkEncoder::create(
                    out_path,
                    out_w,
                    out_h,
                    out_fps,
                    bitrate,
                    true,
                    has_audio,
                )?;

                // Stream frame 0 then remaining frames one-by-one (constant ~1-frame RAM!).
                let first_bgra = first_frame.to_bgra();
                let first_tight = extract_tight_bgra(&first_bgra);
                encoder.write_video_frame_bgra(
                    &first_tight,
                    (first_export_ts as i64) * 10_000,
                    (durations_ms[0] as i64) * 10_000,
                )?;
                drop(first_frame);

                for (&(frame_idx, orig_ts, export_ts), &dur_ms) in
                    scaled_plan.iter().skip(1).zip(durations_ms.iter().skip(1))
                {
                    let frame = composite_plan_frame(frame_idx, orig_ts, export_ts)?;
                    let bgra = frame.to_bgra();
                    let tight = extract_tight_bgra(&bgra);
                    encoder.write_video_frame_bgra(
                        &tight,
                        (export_ts as i64) * 10_000,
                        (dur_ms as i64) * 10_000,
                    )?;
                }

                if has_audio {
                    encoder.write_audio_pcm_f32(&final_audio, 0)?;
                }

                encoder.finish()?;
            }
            RecordingFormat::Gif => {
                let mut gif_frames: Vec<(RgbaFrame, u16)> = Vec::with_capacity(scaled_plan.len());
                for (&(frame_idx, orig_ts, export_ts), &dur_ms) in
                    scaled_plan.iter().zip(durations_ms.iter())
                {
                    let frame = composite_plan_frame(frame_idx, orig_ts, export_ts)?;
                    let cs = ((dur_ms + 5) / 10).clamp(1, u16::MAX as u64) as u16;
                    gif_frames.push((frame, cs));
                }
                // Progress overlay was already composited above, so pass None to avoid duplication.
                let bytes = encode_gif_frames(&gif_frames, options.quality, None)?;
                std::fs::write(out_path, bytes)?;
            }
            RecordingFormat::Webp => {
                let mut webp_frames: Vec<(RgbaFrame, u32)> = Vec::with_capacity(scaled_plan.len());
                for (&(frame_idx, orig_ts, export_ts), &dur_ms) in
                    scaled_plan.iter().zip(durations_ms.iter())
                {
                    let frame = composite_plan_frame(frame_idx, orig_ts, export_ts)?;
                    webp_frames.push((frame, dur_ms.clamp(1, u32::MAX as u64) as u32));
                }
                let bytes = encode_animated_webp_frames(&webp_frames)?;
                std::fs::write(out_path, bytes)?;
            }
            RecordingFormat::Apng => {
                let mut apng_frames: Vec<(RgbaFrame, u32)> = Vec::with_capacity(scaled_plan.len());
                for (&(frame_idx, orig_ts, export_ts), &dur_ms) in
                    scaled_plan.iter().zip(durations_ms.iter())
                {
                    let frame = composite_plan_frame(frame_idx, orig_ts, export_ts)?;
                    apng_frames.push((frame, dur_ms.clamp(1, u32::MAX as u64) as u32));
                }
                let bytes = encode_apng_frames(&apng_frames)?;
                std::fs::write(out_path, bytes)?;
            }
        }

        Ok(())
    }
}

/// Downscale oversized webcam camera frames (e.g. 1080p) to fit the PiP target size (capped at
/// 320x240) before writing to the non-destructive webcam sidecar spool.
fn compact_webcam_frame(cfg: &WebcamOverlayConfig, frame: &RgbaFrame) -> RgbaFrame {
    let max_w = cfg.bounds.width.clamp(64, 320);
    let max_h = cfg.bounds.height.clamp(64, 240);
    if frame.width <= max_w && frame.height <= max_h {
        return frame.clone();
    }
    let scale = (max_w as f32 / frame.width.max(1) as f32)
        .min(max_h as f32 / frame.height.max(1) as f32)
        .min(1.0);
    let dst_w = ((frame.width as f32 * scale).round() as u32).max(1);
    let dst_h = ((frame.height as f32 * scale).round() as u32).max(1);
    let mut out = vec![0u8; (dst_w * dst_h * 4) as usize];
    for y in 0..dst_h {
        let sy = ((y as u64 * frame.height as u64) / dst_h as u64)
            .min(frame.height.saturating_sub(1) as u64) as u32;
        for x in 0..dst_w {
            let sx = ((x as u64 * frame.width as u64) / dst_w as u64)
                .min(frame.width.saturating_sub(1) as u64) as u32;
            let c = frame.pixel_at(sx, sy).unwrap_or(RgbaColor::TRANSPARENT);
            let off = ((y * dst_w + x) * 4) as usize;
            out[off] = c.r;
            out[off + 1] = c.g;
            out[off + 2] = c.b;
            out[off + 3] = c.a;
        }
    }
    RgbaFrame::from_vec(dst_w, dst_h, dst_w * 4, out).unwrap_or_else(|| frame.clone())
}

fn extract_tight_bgra(frame: &BgraFrame) -> Vec<u8> {
    let row_bytes = (frame.width as usize) * 4;
    if frame.stride as usize == row_bytes && frame.data.len() == row_bytes * (frame.height as usize)
    {
        return frame.data.to_vec();
    }
    let mut out = vec![0u8; row_bytes * (frame.height as usize)];
    for y in 0..frame.height as usize {
        let src = y * (frame.stride as usize);
        let dst = y * row_bytes;
        out[dst..dst + row_bytes].copy_from_slice(&frame.data[src..src + row_bytes]);
    }
    out
}

fn alpha_blit_overlay(dst: &mut [u8], dst_w: u32, dst_h: u32, overlay: &RgbaFrame) {
    let max_w = dst_w.min(overlay.width);
    let max_h = dst_h.min(overlay.height);
    for y in 0..max_h {
        for x in 0..max_w {
            if let Some(col) = overlay.pixel_at(x, y) {
                if col.a > 0 {
                    blend_pixel(
                        dst,
                        dst_w,
                        dst_h,
                        x as i32,
                        y as i32,
                        RgbaColor::rgba(col.r, col.g, col.b, col.a),
                        1.0,
                    );
                }
            }
        }
    }
}

fn write_f32_pcm_file(path: &Path, samples: &[f32]) -> Result<(), RecorderError> {
    let file = File::create(path)?;
    let mut writer = BufWriter::with_capacity(64 * 1024, file);
    for &s in samples {
        writer.write_all(&s.to_le_bytes())?;
    }
    writer.flush()?;
    Ok(())
}

fn read_f32_pcm_file(path: &Path) -> Result<Vec<f32>, RecorderError> {
    let bytes = std::fs::read(path)?;
    let count = bytes.len() / 4;
    let mut out = Vec::with_capacity(count);
    for chunk in bytes.chunks_exact(4) {
        out.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    Ok(out)
}
