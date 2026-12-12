//! Pure-Rust frame decoder & timer-driven playback engine for Dynamic Pins
//! (`GIF`, `APNG`, and Animated `WebP`).

use crate::error::PinError;
use core_types::{BgraFrame, DynamicImageFormat};
use std::io::Cursor;
use std::path::Path;

/// Minimum sane frame duration in milliseconds (prevents spin-looping on 0ms GIF frames).
const DEFAULT_ZERO_DELAY_MS: u32 = 100;
const MIN_FRAME_DELAY_MS: u32 = 16;

/// Single decoded composited animation frame ready for fast BGRA blitting.
#[derive(Debug, Clone)]
pub struct AnimationFrame {
    pub frame: BgraFrame,
    pub delay_ms: u32,
}

/// Complete decoded animation payload kept in memory for a Dynamic Pin.
#[derive(Debug, Clone)]
pub struct DecodedAnimation {
    pub width: u32,
    pub height: u32,
    pub format: DynamicImageFormat,
    pub frames: Vec<AnimationFrame>,
}

impl DecodedAnimation {
    pub fn frame_count(&self) -> u32 {
        self.frames.len() as u32
    }

    pub fn frame_at(&self, index: u32) -> Option<&AnimationFrame> {
        if self.frames.is_empty() {
            return None;
        }
        let idx = (index as usize) % self.frames.len();
        self.frames.get(idx)
    }
}

/// Playback state machine for a Dynamic Pin (`Space`, `←`/`→`, `↑`/`↓`, `R`).
#[derive(Debug, Clone)]
pub struct DynamicPlaybackState {
    pub animation: DecodedAnimation,
    pub current_frame: u32,
    pub playing: bool,
    /// Playback speed multiplier clamped to `0.1..=8.0`.
    pub speed: f32,
    /// Accumulated elapsed time (ms) toward the next frame transition.
    pub accumulator_ms: f32,
}

impl DynamicPlaybackState {
    pub const MIN_SPEED: f32 = 0.1;
    pub const MAX_SPEED: f32 = 8.0;
    pub const SPEED_STEP_FACTOR: f32 = 1.5;

    pub fn new(animation: DecodedAnimation) -> Self {
        let playing = animation.frame_count() > 1;
        Self {
            animation,
            current_frame: 0,
            playing,
            speed: 1.0,
            accumulator_ms: 0.0,
        }
    }

    pub fn frame_count(&self) -> u32 {
        self.animation.frame_count()
    }

    pub fn current_bgra(&self) -> Option<&BgraFrame> {
        self.animation.frame_at(self.current_frame).map(|f| &f.frame)
    }

    /// `Space`: toggle playback.
    pub fn toggle_play_pause(&mut self) -> bool {
        if self.frame_count() <= 1 {
            self.playing = false;
            return false;
        }
        self.playing = !self.playing;
        self.playing
    }

    /// `→`: step forward one frame and pause (PixPin spec).
    pub fn step_next(&mut self) -> u32 {
        let count = self.frame_count();
        if count == 0 {
            return 0;
        }
        self.playing = false;
        self.accumulator_ms = 0.0;
        self.current_frame = (self.current_frame + 1) % count;
        self.current_frame
    }

    /// `←`: step backward one frame and pause (PixPin spec).
    pub fn step_prev(&mut self) -> u32 {
        let count = self.frame_count();
        if count == 0 {
            return 0;
        }
        self.playing = false;
        self.accumulator_ms = 0.0;
        self.current_frame = if self.current_frame == 0 {
            count - 1
        } else {
            self.current_frame - 1
        };
        self.current_frame
    }

    /// `↑`: speed × 1.5 clamped to `0.1x..=8.0x`.
    pub fn speed_up(&mut self) -> f32 {
        self.speed = (self.speed * Self::SPEED_STEP_FACTOR).clamp(Self::MIN_SPEED, Self::MAX_SPEED);
        self.speed
    }

    /// `↓`: speed ÷ 1.5 clamped to `0.1x..=8.0x`.
    pub fn speed_down(&mut self) -> f32 {
        self.speed = (self.speed / Self::SPEED_STEP_FACTOR).clamp(Self::MIN_SPEED, Self::MAX_SPEED);
        self.speed
    }

    /// `R`: reset speed to `1.0x`.
    pub fn reset_speed(&mut self) -> f32 {
        self.speed = 1.0;
        self.speed
    }

    /// Set playback speed directly, clamped to `0.1..=8.0`.
    pub fn set_speed(&mut self, speed: f32) {
        if speed.is_finite() {
            self.speed = speed.clamp(Self::MIN_SPEED, Self::MAX_SPEED);
        }
    }

    /// Advance timer by `dt_ms` wall-clock milliseconds; returns `true` if `current_frame` changed.
    pub fn advance(&mut self, dt_ms: u32) -> bool {
        let count = self.frame_count();
        if !self.playing || count <= 1 || dt_ms == 0 {
            return false;
        }
        let scaled_dt = (dt_ms as f32) * self.speed.clamp(Self::MIN_SPEED, Self::MAX_SPEED);
        self.accumulator_ms += scaled_dt;

        let mut changed = false;
        // Guard against pathological huge dt jumps looping endlessly.
        let mut steps = 0usize;
        while steps < count as usize * 2 {
            let delay = self
                .animation
                .frame_at(self.current_frame)
                .map_or(DEFAULT_ZERO_DELAY_MS, |f| f.delay_ms.max(MIN_FRAME_DELAY_MS))
                as f32;
            if self.accumulator_ms < delay {
                break;
            }
            self.accumulator_ms -= delay;
            self.current_frame = (self.current_frame + 1) % count;
            changed = true;
            steps += 1;
        }
        if steps >= count as usize * 2 {
            self.accumulator_ms = 0.0;
        }
        changed
    }

    /// 1-based frame counter label (e.g., `"12/48"`).
    pub fn frame_counter_label(&self) -> String {
        let count = self.frame_count();
        if count == 0 {
            "0/0".into()
        } else {
            format!("{}/{}", (self.current_frame % count) + 1, count)
        }
    }

    /// Human-readable speed indicator (e.g., `"1.5x"`).
    pub fn speed_label(&self) -> String {
        format!("{:.1}x", self.speed)
    }
}

/// Detect dynamic format from file header magic bytes, falling back to extension.
pub fn detect_dynamic_format(bytes: &[u8], path: Option<&Path>) -> Option<DynamicImageFormat> {
    if bytes.len() >= 6 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
        return Some(DynamicImageFormat::Gif);
    }
    if bytes.len() >= 8 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        return Some(DynamicImageFormat::Apng);
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(DynamicImageFormat::AnimatedWebp);
    }
    let ext = path?.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "gif" => Some(DynamicImageFormat::Gif),
        "apng" | "png" => Some(DynamicImageFormat::Apng),
        "webp" => Some(DynamicImageFormat::AnimatedWebp),
        _ => None,
    }
}

/// Decode a Dynamic Pin media file from disk.
pub fn decode_dynamic_file(
    path: &Path,
    format: DynamicImageFormat,
) -> Result<DecodedAnimation, PinError> {
    let bytes = std::fs::read(path)?;
    decode_dynamic_bytes(&bytes, format)
}

/// Decode a Dynamic Pin media buffer (`GIF`, `APNG`, or Animated `WebP`) into composited BGRA frames.
pub fn decode_dynamic_bytes(
    bytes: &[u8],
    format: DynamicImageFormat,
) -> Result<DecodedAnimation, PinError> {
    match format {
        DynamicImageFormat::Gif => decode_gif(bytes),
        DynamicImageFormat::Apng => decode_apng(bytes),
        DynamicImageFormat::AnimatedWebp => decode_animated_webp(bytes),
    }
}

fn decode_gif(bytes: &[u8]) -> Result<DecodedAnimation, PinError> {
    let mut opts = gif::DecodeOptions::new();
    opts.set_color_output(gif::ColorOutput::RGBA);
    let mut decoder = opts
        .read_info(Cursor::new(bytes))
        .map_err(|e| PinError::Render(format!("GIF header decode failed: {e}")))?;

    let canvas_w = decoder.width() as u32;
    let canvas_h = decoder.height() as u32;
    if canvas_w == 0 || canvas_h == 0 {
        return Err(PinError::Render("GIF has zero dimensions".into()));
    }

    let canvas_bytes = (canvas_w as usize)
        .checked_mul(canvas_h as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| PinError::Render("GIF canvas size overflow".into()))?;
    let mut canvas = vec![0u8; canvas_bytes];
    let mut frames = Vec::new();

    while let Some(frame) = decoder
        .read_next_frame()
        .map_err(|e| PinError::Render(format!("GIF frame decode failed: {e}")))?
    {
        let prev_canvas = if frame.dispose == gif::DisposalMethod::Previous {
            Some(canvas.clone())
        } else {
            None
        };

        let fx = frame.left as u32;
        let fy = frame.top as u32;
        let fw = frame.width as u32;
        let fh = frame.height as u32;
        let src = &frame.buffer;

        for y in 0..fh {
            let dy = fy + y;
            if dy >= canvas_h {
                break;
            }
            for x in 0..fw {
                let dx = fx + x;
                if dx >= canvas_w {
                    break;
                }
                let sidx = ((y as usize) * (fw as usize) + (x as usize)) * 4;
                if sidx + 3 >= src.len() {
                    continue;
                }
                let sa = src[sidx + 3];
                if sa > 0 {
                    let didx = ((dy as usize) * (canvas_w as usize) + (dx as usize)) * 4;
                    canvas[didx] = src[sidx];
                    canvas[didx + 1] = src[sidx + 1];
                    canvas[didx + 2] = src[sidx + 2];
                    canvas[didx + 3] = sa;
                }
            }
        }

        let delay_ms = if frame.delay == 0 {
            DEFAULT_ZERO_DELAY_MS
        } else {
            ((frame.delay as u32) * 10).max(MIN_FRAME_DELAY_MS)
        };
        let bgra = rgba_slice_to_bgra_frame(&canvas, canvas_w, canvas_h)?;
        frames.push(AnimationFrame {
            frame: bgra,
            delay_ms,
        });

        match frame.dispose {
            gif::DisposalMethod::Background => {
                clear_rect_rgba(&mut canvas, canvas_w, canvas_h, fx, fy, fw, fh);
            }
            gif::DisposalMethod::Previous => {
                if let Some(prev) = prev_canvas {
                    canvas = prev;
                }
            }
            gif::DisposalMethod::Any | gif::DisposalMethod::Keep => {}
        }
    }

    if frames.is_empty() {
        return Err(PinError::Render("GIF contains zero frames".into()));
    }

    Ok(DecodedAnimation {
        width: canvas_w,
        height: canvas_h,
        format: DynamicImageFormat::Gif,
        frames,
    })
}

fn decode_apng(bytes: &[u8]) -> Result<DecodedAnimation, PinError> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| PinError::Render(format!("APNG/PNG header decode failed: {e}")))?;

    let canvas_w = reader.info().width;
    let canvas_h = reader.info().height;
    if canvas_w == 0 || canvas_h == 0 {
        return Err(PinError::Render("APNG/PNG has zero dimensions".into()));
    }

    let expected_frames = reader
        .info()
        .animation_control()
        .map_or(1, |ac| ac.num_frames.max(1));

    let max_buf_size = reader
        .output_buffer_size()
        .ok_or_else(|| PinError::Render("PNG output buffer size overflow".into()))?;
    let mut raw_buf = vec![0u8; max_buf_size];

    let canvas_bytes = (canvas_w as usize)
        .checked_mul(canvas_h as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| PinError::Render("APNG canvas size overflow".into()))?;
    let mut canvas = vec![0u8; canvas_bytes];
    let mut frames = Vec::with_capacity(expected_frames as usize);

    for _ in 0..expected_frames {
        let out_info = match reader.next_frame(&mut raw_buf) {
            Ok(info) => info,
            Err(_) if !frames.is_empty() => break,
            Err(e) => return Err(PinError::Render(format!("APNG frame decode failed: {e}"))),
        };

        let fc = reader.info().frame_control().copied();
        let (fx, fy, fw, fh, delay_ms, dispose_op, blend_op) = if let Some(fc) = fc {
            let den = if fc.delay_den == 0 { 100 } else { fc.delay_den };
            let delay_ms = if fc.delay_num == 0 {
                DEFAULT_ZERO_DELAY_MS
            } else {
                (((fc.delay_num as u64) * 1000) / (den as u64)).max(MIN_FRAME_DELAY_MS as u64)
                    as u32
            };
            (
                fc.x_offset,
                fc.y_offset,
                fc.width.min(out_info.width),
                fc.height.min(out_info.height),
                delay_ms,
                fc.dispose_op,
                fc.blend_op,
            )
        } else {
            (
                0,
                0,
                out_info.width,
                out_info.height,
                DEFAULT_ZERO_DELAY_MS,
                png::DisposeOp::None,
                png::BlendOp::Source,
            )
        };

        let prev_canvas = if dispose_op == png::DisposeOp::Previous {
            Some(canvas.clone())
        } else {
            None
        };

        let sub_rgba = convert_png_subframe_to_rgba(
            &raw_buf[..out_info.buffer_size()],
            out_info.width,
            out_info.height,
            out_info.color_type,
        )?;

        for y in 0..fh {
            let dy = fy + y;
            if dy >= canvas_h {
                break;
            }
            for x in 0..fw {
                let dx = fx + x;
                if dx >= canvas_w {
                    break;
                }
                let sidx = ((y as usize) * (out_info.width as usize) + (x as usize)) * 4;
                let didx = ((dy as usize) * (canvas_w as usize) + (dx as usize)) * 4;
                let sr = sub_rgba[sidx];
                let sg = sub_rgba[sidx + 1];
                let sb = sub_rgba[sidx + 2];
                let sa = sub_rgba[sidx + 3];

                match blend_op {
                    png::BlendOp::Source => {
                        canvas[didx] = sr;
                        canvas[didx + 1] = sg;
                        canvas[didx + 2] = sb;
                        canvas[didx + 3] = sa;
                    }
                    png::BlendOp::Over => {
                        alpha_over_rgba(
                            &mut canvas[didx..didx + 4],
                            [sr, sg, sb, sa],
                        );
                    }
                }
            }
        }

        let bgra = rgba_slice_to_bgra_frame(&canvas, canvas_w, canvas_h)?;
        frames.push(AnimationFrame {
            frame: bgra,
            delay_ms,
        });

        match dispose_op {
            png::DisposeOp::Background => {
                clear_rect_rgba(&mut canvas, canvas_w, canvas_h, fx, fy, fw, fh);
            }
            png::DisposeOp::Previous => {
                if let Some(prev) = prev_canvas {
                    canvas = prev;
                }
            }
            png::DisposeOp::None => {}
        }
    }

    if frames.is_empty() {
        return Err(PinError::Render("APNG contains zero frames".into()));
    }

    Ok(DecodedAnimation {
        width: canvas_w,
        height: canvas_h,
        format: DynamicImageFormat::Apng,
        frames,
    })
}

fn decode_animated_webp(bytes: &[u8]) -> Result<DecodedAnimation, PinError> {
    let mut decoder = image_webp::WebPDecoder::new(Cursor::new(bytes))
        .map_err(|e| PinError::Render(format!("WebP header decode failed: {e}")))?;

    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 {
        return Err(PinError::Render("WebP has zero dimensions".into()));
    }
    let has_alpha = decoder.has_alpha();
    let buf_size = decoder
        .output_buffer_size()
        .ok_or_else(|| PinError::Render("WebP output buffer size overflow".into()))?;
    let mut raw_buf = vec![0u8; buf_size];
    let mut frames = Vec::new();

    if decoder.is_animated() {
        let count = decoder.num_frames().max(1);
        for _ in 0..count {
            match decoder.read_frame(&mut raw_buf) {
                Ok(duration_ms) => {
                    let delay_ms = if duration_ms == 0 {
                        DEFAULT_ZERO_DELAY_MS
                    } else {
                        duration_ms.max(MIN_FRAME_DELAY_MS)
                    };
                    let bgra = webp_buf_to_bgra_frame(&raw_buf, width, height, has_alpha)?;
                    frames.push(AnimationFrame {
                        frame: bgra,
                        delay_ms,
                    });
                }
                Err(image_webp::DecodingError::NoMoreFrames) => break,
                Err(e) => {
                    return Err(PinError::Render(format!("Animated WebP frame decode failed: {e}")));
                }
            }
        }
    } else {
        decoder
            .read_image(&mut raw_buf)
            .map_err(|e| PinError::Render(format!("Static WebP decode failed: {e}")))?;
        let bgra = webp_buf_to_bgra_frame(&raw_buf, width, height, has_alpha)?;
        frames.push(AnimationFrame {
            frame: bgra,
            delay_ms: DEFAULT_ZERO_DELAY_MS,
        });
    }

    if frames.is_empty() {
        return Err(PinError::Render("WebP contains zero frames".into()));
    }

    Ok(DecodedAnimation {
        width,
        height,
        format: DynamicImageFormat::AnimatedWebp,
        frames,
    })
}

fn webp_buf_to_bgra_frame(
    buf: &[u8],
    width: u32,
    height: u32,
    has_alpha: bool,
) -> Result<BgraFrame, PinError> {
    let pixel_count = (width as usize) * (height as usize);
    let mut bgra = vec![0u8; pixel_count * 4];
    if has_alpha {
        for (s, d) in buf.chunks_exact(4).zip(bgra.chunks_exact_mut(4)) {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = s[3];
        }
    } else {
        for (s, d) in buf.chunks_exact(3).zip(bgra.chunks_exact_mut(4)) {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = 255;
        }
    }
    BgraFrame::from_vec(width, height, width * 4, bgra)
        .ok_or_else(|| PinError::Render("invalid WebP BGRA buffer size".into()))
}

fn convert_png_subframe_to_rgba(
    raw: &[u8],
    width: u32,
    height: u32,
    color_type: png::ColorType,
) -> Result<Vec<u8>, PinError> {
    let pixels = (width as usize) * (height as usize);
    let mut out = vec![0u8; pixels * 4];
    match color_type {
        png::ColorType::Rgba => {
            let out_len = out.len();
            if raw.len() < out_len {
                return Err(PinError::Render("truncated PNG RGBA buffer".into()));
            }
            out.copy_from_slice(&raw[..out_len]);
        }
        png::ColorType::Rgb => {
            for (s, d) in raw.chunks_exact(3).zip(out.chunks_exact_mut(4)) {
                d[0] = s[0];
                d[1] = s[1];
                d[2] = s[2];
                d[3] = 255;
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for (s, d) in raw.chunks_exact(2).zip(out.chunks_exact_mut(4)) {
                d[0] = s[0];
                d[1] = s[0];
                d[2] = s[0];
                d[3] = s[1];
            }
        }
        png::ColorType::Grayscale => {
            for (&g, d) in raw.iter().zip(out.chunks_exact_mut(4)) {
                d[0] = g;
                d[1] = g;
                d[2] = g;
                d[3] = 255;
            }
        }
        png::ColorType::Indexed => {
            return Err(PinError::Render(
                "unexpected unexpanded indexed PNG after EXPAND transformation".into(),
            ));
        }
    }
    Ok(out)
}

fn rgba_slice_to_bgra_frame(rgba: &[u8], width: u32, height: u32) -> Result<BgraFrame, PinError> {
    let mut bgra = vec![0u8; rgba.len()];
    for (s, d) in rgba.chunks_exact(4).zip(bgra.chunks_exact_mut(4)) {
        d[0] = s[2];
        d[1] = s[1];
        d[2] = s[0];
        d[3] = s[3];
    }
    BgraFrame::from_vec(width, height, width * 4, bgra)
        .ok_or_else(|| PinError::Render("failed to build BGRA frame".into()))
}

fn clear_rect_rgba(
    canvas: &mut [u8],
    canvas_w: u32,
    canvas_h: u32,
    fx: u32,
    fy: u32,
    fw: u32,
    fh: u32,
) {
    for y in 0..fh {
        let dy = fy + y;
        if dy >= canvas_h {
            break;
        }
        for x in 0..fw {
            let dx = fx + x;
            if dx >= canvas_w {
                break;
            }
            let idx = ((dy as usize) * (canvas_w as usize) + (dx as usize)) * 4;
            canvas[idx..idx + 4].fill(0);
        }
    }
}

fn alpha_over_rgba(dst: &mut [u8], src: [u8; 4]) {
    let sa = src[3] as f32 / 255.0;
    if sa >= 1.0 {
        dst.copy_from_slice(&src);
        return;
    }
    if sa <= 0.0 {
        return;
    }
    let da = dst[3] as f32 / 255.0;
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 1e-6 {
        dst.fill(0);
        return;
    }
    for c in 0..3 {
        let sc = src[c] as f32;
        let dc = dst[c] as f32;
        dst[c] = ((sc * sa + dc * da * (1.0 - sa)) / out_a)
            .clamp(0.0, 255.0)
            .round() as u8;
    }
    dst[3] = (out_a * 255.0).clamp(0.0, 255.0).round() as u8;
}
