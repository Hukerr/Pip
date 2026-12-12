//! Zero-dependency JSON serializer/parser for [`CrashRecoveryManifest`] and
//! [`RecordedInputEvent`] lists so crash recovery operates with zero extra crate weight.

use crate::error::RecorderError;
use core_types::{
    BgraFrame, CrashRecoveryManifest, InputEventKind, KeyCategory, PhysicalPoint, PhysicalRect,
    RecordedInputEvent, RecordedMouseButton, RgbaColor, RgbaFrame, WebcamOverlayConfig,
    WebcamShape,
};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub(crate) const SPOOL_MAGIC: &[u8; 8] = b"SPFR0001";
pub(crate) const SPOOL_FRAME_HEADER_LEN: u64 = 28;
pub(crate) const WEBCAM_SPOOL_MAGIC: &[u8; 8] = b"SPWC0001";
pub(crate) const WEBCAM_SPOOL_FILENAME: &str = "webcam_000.spool";
const WEBCAM_RECORD_HEADER_LEN: u64 = 13;

/// Compact per-frame metadata enabling O(1) direct seek into a spooled recording file without
/// buffering raw pixels in RAM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SpoolFrameEntry {
    pub chunk_index: usize,
    /// Byte offset of the 28-byte frame header inside `video_chunk_paths[chunk_index]`.
    pub byte_offset: u64,
    pub timestamp_ms: u64,
    pub width: u32,
    pub height: u32,
    pub origin_x: i32,
    pub origin_y: i32,
    pub payload_len: u32,
}

fn escape_json_str(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn opt_path_json(p: &Option<PathBuf>, out: &mut String) {
    match p {
        Some(path) => escape_json_str(&path.to_string_lossy(), out),
        None => out.push_str("null"),
    }
}

/// Serialize a [`CrashRecoveryManifest`] into standard JSON matching `core_types`'s schema.
pub(crate) fn serialize_manifest_json(m: &CrashRecoveryManifest) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(512);
    s.push_str("{\n  \"session_id\": ");
    escape_json_str(&m.session_id, &mut s);
    let _ = write!(s, ",\n  \"created_at_ms\": {}", m.created_at_ms);
    let _ = write!(
        s,
        ",\n  \"region\": {{\"x\": {}, \"y\": {}, \"width\": {}, \"height\": {}}}",
        m.region.x, m.region.y, m.region.width, m.region.height
    );
    let _ = write!(s, ",\n  \"fps\": {}", m.fps);
    let _ = write!(s, ",\n  \"frame_count\": {}", m.frame_count);
    let _ = write!(s, ",\n  \"duration_ms\": {}", m.duration_ms);
    s.push_str(",\n  \"temp_dir\": ");
    escape_json_str(&m.temp_dir.to_string_lossy(), &mut s);
    s.push_str(",\n  \"video_chunk_paths\": [");
    for (i, p) in m.video_chunk_paths.iter().enumerate() {
        if i > 0 {
            s.push_str(", ");
        }
        escape_json_str(&p.to_string_lossy(), &mut s);
    }
    s.push_str("],\n  \"system_audio_path\": ");
    opt_path_json(&m.system_audio_path, &mut s);
    s.push_str(",\n  \"mic_audio_path\": ");
    opt_path_json(&m.mic_audio_path, &mut s);
    s.push_str(",\n  \"input_events_path\": ");
    opt_path_json(&m.input_events_path, &mut s);
    s.push_str("\n}\n");
    s
}

/// Serialize a list of [`RecordedInputEvent`]s into JSON.
pub(crate) fn serialize_events_json(events: &[RecordedInputEvent]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(events.len() * 64 + 16);
    s.push('[');
    for (i, ev) in events.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        let _ = write!(s, "\n  {{\"timestamp_ms\": {}, \"kind\": ", ev.timestamp_ms);
        match &ev.kind {
            InputEventKind::MouseMove { pos } => {
                let _ = write!(
                    s,
                    "{{\"type\": \"MouseMove\", \"x\": {}, \"y\": {}}}",
                    pos.x, pos.y
                );
            }
            InputEventKind::MouseButton {
                pos,
                button,
                pressed,
            } => {
                let btn = match button {
                    RecordedMouseButton::Left => "Left",
                    RecordedMouseButton::Right => "Right",
                    RecordedMouseButton::Middle => "Middle",
                };
                let _ = write!(
                    s,
                    "{{\"type\": \"MouseButton\", \"x\": {}, \"y\": {}, \"button\": \"{btn}\", \"pressed\": {pressed}}}",
                    pos.x, pos.y
                );
            }
            InputEventKind::MouseWheel {
                pos,
                delta_x,
                delta_y,
            } => {
                let _ = write!(
                    s,
                    "{{\"type\": \"MouseWheel\", \"x\": {}, \"y\": {}, \"delta_x\": {delta_x}, \"delta_y\": {delta_y}}}",
                    pos.x, pos.y
                );
            }
            InputEventKind::KeyPress {
                vk_code,
                label,
                category,
            } => {
                let cat = match category {
                    KeyCategory::Alphanumeric => "Alphanumeric",
                    KeyCategory::Modifier => "Modifier",
                    KeyCategory::ShortcutCombo => "ShortcutCombo",
                    KeyCategory::FunctionOther => "FunctionOther",
                };
                let _ = write!(
                    s,
                    "{{\"type\": \"KeyPress\", \"vk_code\": {vk_code}, \"label\": "
                );
                escape_json_str(label, &mut s);
                let _ = write!(s, ", \"category\": \"{cat}\"}}");
            }
        }
        s.push('}');
    }
    if !events.is_empty() {
        s.push('\n');
    }
    s.push(']');
    s
}

// ============================================================================
// Minimal spec-compliant JSON Value parser
// ============================================================================

#[derive(Debug, Clone)]
enum JsonVal {
    Null,
    Bool(bool),
    Num(i64),
    Str(String),
    Arr(Vec<JsonVal>),
    Obj(Vec<(String, JsonVal)>),
}

impl JsonVal {
    fn as_obj_field(&self, key: &str) -> Option<&JsonVal> {
        let JsonVal::Obj(entries) = self else {
            return None;
        };
        entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            JsonVal::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn as_i64(&self) -> Option<i64> {
        match self {
            JsonVal::Num(n) => Some(*n),
            _ => None,
        }
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            JsonVal::Bool(b) => Some(*b),
            _ => None,
        }
    }

    fn as_opt_path(&self) -> Option<PathBuf> {
        match self {
            JsonVal::Str(s) => Some(PathBuf::from(s)),
            JsonVal::Null => None,
            _ => None,
        }
    }
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn parse_val(&mut self) -> Result<JsonVal, String> {
        match self.peek().ok_or("unexpected EOF")? {
            b'{' => self.parse_obj(),
            b'[' => self.parse_arr(),
            b'"' => self.parse_str().map(JsonVal::Str),
            b't' => self.consume_lit(b"true", JsonVal::Bool(true)),
            b'f' => self.consume_lit(b"false", JsonVal::Bool(false)),
            b'n' => self.consume_lit(b"null", JsonVal::Null),
            b'-' | b'0'..=b'9' => self.parse_num().map(JsonVal::Num),
            other => Err(format!("unexpected byte 0x{other:02X} at {}", self.pos)),
        }
    }

    fn consume_lit(&mut self, lit: &[u8], val: JsonVal) -> Result<JsonVal, String> {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err(format!("invalid literal at {}", self.pos))
        }
    }

    fn parse_num(&mut self) -> Result<i64, String> {
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|e| e.to_string())?;
        s.parse::<i64>().map_err(|e| e.to_string())
    }

    fn parse_str(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err("expected '\"'".into());
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            if b == b'"' {
                return Ok(out);
            }
            if b == b'\\' {
                let esc = *self.bytes.get(self.pos).ok_or("truncated escape")?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        if self.pos + 4 > self.bytes.len() {
                            return Err("truncated \\u escape".into());
                        }
                        let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
                            .map_err(|e| e.to_string())?;
                        self.pos += 4;
                        let code = u32::from_str_radix(hex, 16).map_err(|e| e.to_string())?;
                        if let Some(ch) = char::from_u32(code) {
                            out.push(ch);
                        }
                    }
                    other => out.push(other as char),
                }
            } else {
                // Decode valid UTF-8 char from current slice
                let ch_start = self.pos - 1;
                let rest = std::str::from_utf8(&self.bytes[ch_start..])
                    .map_err(|e| e.to_string())?;
                let ch = rest.chars().next().ok_or("empty utf8")?;
                out.push(ch);
                self.pos = ch_start + ch.len_utf8();
            }
        }
        Err("unterminated string".into())
    }

    fn parse_arr(&mut self) -> Result<JsonVal, String> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonVal::Arr(items));
        }
        loop {
            items.push(self.parse_val()?);
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonVal::Arr(items));
                }
                _ => return Err(format!("expected ',' or ']' at {}", self.pos)),
            }
        }
    }

    fn parse_obj(&mut self) -> Result<JsonVal, String> {
        self.pos += 1; // '{'
        let mut entries = Vec::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonVal::Obj(entries));
        }
        loop {
            let key = self.parse_str()?;
            if self.peek() != Some(b':') {
                return Err(format!("expected ':' at {}", self.pos));
            }
            self.pos += 1;
            let val = self.parse_val()?;
            entries.push((key, val));
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonVal::Obj(entries));
                }
                _ => return Err(format!("expected ',' or '}}' at {}", self.pos)),
            }
        }
    }
}

/// Deserialize a [`CrashRecoveryManifest`] from JSON text.
pub(crate) fn parse_manifest_json(text: &str) -> Result<CrashRecoveryManifest, RecorderError> {
    let val = Parser::new(text)
        .parse_val()
        .map_err(|e| RecorderError::InvalidState(format!("invalid manifest JSON: {e}")))?;

    let session_id = val
        .as_obj_field("session_id")
        .and_then(JsonVal::as_str)
        .ok_or_else(|| RecorderError::InvalidState("manifest missing session_id".into()))?
        .to_string();
    let created_at_ms = val
        .as_obj_field("created_at_ms")
        .and_then(JsonVal::as_i64)
        .unwrap_or(0);
    let reg = val
        .as_obj_field("region")
        .ok_or_else(|| RecorderError::InvalidState("manifest missing region".into()))?;
    let region = PhysicalRect::new(
        reg.as_obj_field("x").and_then(JsonVal::as_i64).unwrap_or(0) as i32,
        reg.as_obj_field("y").and_then(JsonVal::as_i64).unwrap_or(0) as i32,
        reg.as_obj_field("width")
            .and_then(JsonVal::as_i64)
            .unwrap_or(0)
            .max(0) as u32,
        reg.as_obj_field("height")
            .and_then(JsonVal::as_i64)
            .unwrap_or(0)
            .max(0) as u32,
    );
    let fps = val
        .as_obj_field("fps")
        .and_then(JsonVal::as_i64)
        .unwrap_or(24)
        .max(1) as u32;
    let frame_count = val
        .as_obj_field("frame_count")
        .and_then(JsonVal::as_i64)
        .unwrap_or(0)
        .max(0) as u64;
    let duration_ms = val
        .as_obj_field("duration_ms")
        .and_then(JsonVal::as_i64)
        .unwrap_or(0)
        .max(0) as u64;
    let temp_dir = val
        .as_obj_field("temp_dir")
        .and_then(JsonVal::as_str)
        .map(PathBuf::from)
        .unwrap_or_default();

    let mut video_chunk_paths = Vec::new();
    if let Some(JsonVal::Arr(arr)) = val.as_obj_field("video_chunk_paths") {
        for item in arr {
            if let Some(s) = item.as_str() {
                video_chunk_paths.push(PathBuf::from(s));
            }
        }
    }
    let system_audio_path = val
        .as_obj_field("system_audio_path")
        .and_then(JsonVal::as_opt_path);
    let mic_audio_path = val
        .as_obj_field("mic_audio_path")
        .and_then(JsonVal::as_opt_path);
    let input_events_path = val
        .as_obj_field("input_events_path")
        .and_then(JsonVal::as_opt_path);

    Ok(CrashRecoveryManifest {
        session_id,
        created_at_ms,
        region,
        fps,
        frame_count,
        duration_ms,
        temp_dir,
        video_chunk_paths,
        system_audio_path,
        mic_audio_path,
        input_events_path,
    })
}

/// Deserialize a [`RecordedInputEvent`] array from JSON text.
pub(crate) fn parse_events_json(text: &str) -> Result<Vec<RecordedInputEvent>, RecorderError> {
    let val = Parser::new(text)
        .parse_val()
        .map_err(|e| RecorderError::InvalidState(format!("invalid events JSON: {e}")))?;
    let JsonVal::Arr(items) = val else {
        return Ok(Vec::new());
    };

    let mut events = Vec::with_capacity(items.len());
    for item in items {
        let ts = item
            .as_obj_field("timestamp_ms")
            .and_then(JsonVal::as_i64)
            .unwrap_or(0)
            .max(0) as u64;
        let Some(kind_obj) = item.as_obj_field("kind") else {
            continue;
        };
        let kind_type = kind_obj
            .as_obj_field("type")
            .and_then(JsonVal::as_str)
            .unwrap_or("");
        let kind = match kind_type {
            "MouseMove" => {
                let x = kind_obj.as_obj_field("x").and_then(JsonVal::as_i64).unwrap_or(0) as i32;
                let y = kind_obj.as_obj_field("y").and_then(JsonVal::as_i64).unwrap_or(0) as i32;
                InputEventKind::MouseMove {
                    pos: PhysicalPoint::new(x, y),
                }
            }
            "MouseButton" => {
                let x = kind_obj.as_obj_field("x").and_then(JsonVal::as_i64).unwrap_or(0) as i32;
                let y = kind_obj.as_obj_field("y").and_then(JsonVal::as_i64).unwrap_or(0) as i32;
                let button = match kind_obj
                    .as_obj_field("button")
                    .and_then(JsonVal::as_str)
                    .unwrap_or("Left")
                {
                    "Right" => RecordedMouseButton::Right,
                    "Middle" => RecordedMouseButton::Middle,
                    _ => RecordedMouseButton::Left,
                };
                let pressed = kind_obj
                    .as_obj_field("pressed")
                    .and_then(JsonVal::as_bool)
                    .unwrap_or(true);
                InputEventKind::MouseButton {
                    pos: PhysicalPoint::new(x, y),
                    button,
                    pressed,
                }
            }
            "MouseWheel" => {
                let x = kind_obj.as_obj_field("x").and_then(JsonVal::as_i64).unwrap_or(0) as i32;
                let y = kind_obj.as_obj_field("y").and_then(JsonVal::as_i64).unwrap_or(0) as i32;
                let dx = kind_obj
                    .as_obj_field("delta_x")
                    .and_then(JsonVal::as_i64)
                    .unwrap_or(0) as i32;
                let dy = kind_obj
                    .as_obj_field("delta_y")
                    .and_then(JsonVal::as_i64)
                    .unwrap_or(0) as i32;
                InputEventKind::MouseWheel {
                    pos: PhysicalPoint::new(x, y),
                    delta_x: dx,
                    delta_y: dy,
                }
            }
            "KeyPress" => {
                let vk = kind_obj
                    .as_obj_field("vk_code")
                    .and_then(JsonVal::as_i64)
                    .unwrap_or(0)
                    .max(0) as u32;
                let label = kind_obj
                    .as_obj_field("label")
                    .and_then(JsonVal::as_str)
                    .unwrap_or("")
                    .to_string();
                let category = match kind_obj
                    .as_obj_field("category")
                    .and_then(JsonVal::as_str)
                    .unwrap_or("Alphanumeric")
                {
                    "Modifier" => KeyCategory::Modifier,
                    "ShortcutCombo" => KeyCategory::ShortcutCombo,
                    "FunctionOther" => KeyCategory::FunctionOther,
                    _ => KeyCategory::Alphanumeric,
                };
                InputEventKind::KeyPress {
                    vk_code: vk,
                    label,
                    category,
                }
            }
            _ => continue,
        };
        events.push(RecordedInputEvent {
            timestamp_ms: ts,
            kind,
        });
    }
    Ok(events)
}

/// Atomically write JSON text to `path` (write `.tmp` then rename/replace for crash safety).
pub(crate) fn write_json_atomic(path: &Path, content: &str) -> Result<(), RecorderError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, content.as_bytes())?;
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

// ============================================================================
// O(1) Seekable Video Spool & Optional Webcam Sidecar Spool Indexing
// ============================================================================

/// Scan spool chunk headers ONCE using `SeekFrom::Start` (zero pixel reads or pixel allocations!)
/// to build an O(1) random-access frame index. Gracefully stops at truncated crash tails.
pub(crate) fn scan_spool_frame_index(
    chunk_paths: &[PathBuf],
) -> Result<Vec<SpoolFrameEntry>, RecorderError> {
    let mut entries = Vec::new();
    for (chunk_index, path) in chunk_paths.iter().enumerate() {
        if !path.is_file() {
            continue;
        }
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("mp4"))
        {
            continue;
        }

        let mut file = File::open(path)?;
        let file_len = file.metadata()?.len();
        if file_len < SPOOL_MAGIC.len() as u64 {
            continue;
        }
        let mut magic = [0u8; 8];
        if file.read_exact(&mut magic).is_err() || &magic != SPOOL_MAGIC {
            continue;
        }

        let mut offset = SPOOL_MAGIC.len() as u64;
        let mut hdr = [0u8; 28];
        while offset.saturating_add(SPOOL_FRAME_HEADER_LEN) <= file_len {
            if file.read_exact(&mut hdr).is_err() {
                break;
            }
            let ts_ms = u64::from_le_bytes(hdr[0..8].try_into().unwrap());
            let w = u32::from_le_bytes(hdr[8..12].try_into().unwrap());
            let h = u32::from_le_bytes(hdr[12..16].try_into().unwrap());
            let ox = i32::from_le_bytes(hdr[16..20].try_into().unwrap());
            let oy = i32::from_le_bytes(hdr[20..24].try_into().unwrap());
            let payload_len = u32::from_le_bytes(hdr[24..28].try_into().unwrap());

            let expected = (w as u64).saturating_mul(h as u64).saturating_mul(4);
            let next_offset = offset
                .saturating_add(SPOOL_FRAME_HEADER_LEN)
                .saturating_add(payload_len as u64);
            if w == 0 || h == 0 || payload_len as u64 != expected || next_offset > file_len {
                // Gracefully stop at truncated tail after an unexpected crash.
                break;
            }

            entries.push(SpoolFrameEntry {
                chunk_index,
                byte_offset: offset,
                timestamp_ms: ts_ms,
                width: w,
                height: h,
                origin_x: ox,
                origin_y: oy,
                payload_len,
            });
            offset = next_offset;
            file.seek(SeekFrom::Start(offset))?;
        }
    }
    Ok(entries)
}

/// Seek directly to a single indexed frame inside `file` and read ONLY that frame's BGRA bytes.
pub(crate) fn read_indexed_spool_frame(
    file: &mut File,
    entry: &SpoolFrameEntry,
) -> Result<BgraFrame, RecorderError> {
    let payload_offset = entry.byte_offset.saturating_add(SPOOL_FRAME_HEADER_LEN);
    file.seek(SeekFrom::Start(payload_offset))?;
    let mut buf = vec![0u8; entry.payload_len as usize];
    file.read_exact(&mut buf)?;
    let mut frame = BgraFrame::from_vec(entry.width, entry.height, entry.width * 4, buf)
        .ok_or_else(|| {
            RecorderError::InvalidState(format!(
                "corrupt spool frame dimensions {}x{} (len={})",
                entry.width, entry.height, entry.payload_len
            ))
        })?;
    frame.origin = PhysicalPoint::new(entry.origin_x, entry.origin_y);
    Ok(frame)
}

/// Write a single video frame's webcam PiP snapshot(s) (up to 2 cameras) to the sidecar webcam
/// spool and return the total bytes written.
pub(crate) fn write_webcam_spool_record<W: Write>(
    writer: &mut W,
    frame_index: usize,
    webcams: &[(WebcamOverlayConfig, RgbaFrame)],
) -> Result<u64, RecorderError> {
    let count = webcams.len().min(2);
    let mut payload = Vec::new();
    for (cfg, frame) in webcams.iter().take(count) {
        let tight = crate::gif_enc::extract_tight_rgba(frame);
        let id_bytes = cfg.device_id.as_bytes();
        payload.extend_from_slice(&(id_bytes.len() as u32).to_le_bytes());
        payload.extend_from_slice(id_bytes);
        payload.push(u8::from(cfg.enabled));
        payload.extend_from_slice(&cfg.bounds.x.to_le_bytes());
        payload.extend_from_slice(&cfg.bounds.y.to_le_bytes());
        payload.extend_from_slice(&cfg.bounds.width.to_le_bytes());
        payload.extend_from_slice(&cfg.bounds.height.to_le_bytes());
        match cfg.shape {
            WebcamShape::Rectangle { corner_radius } => {
                payload.push(0);
                payload.extend_from_slice(&corner_radius.to_le_bytes());
                payload.extend_from_slice(&0.0f32.to_le_bytes());
            }
            WebcamShape::Circle { pan_x, pan_y } => {
                payload.push(1);
                payload.extend_from_slice(&pan_x.to_le_bytes());
                payload.extend_from_slice(&pan_y.to_le_bytes());
            }
        }
        payload.push(cfg.rotation_steps);
        payload.push(u8::from(cfg.mirror_horizontal));
        payload.extend_from_slice(&cfg.border_width.to_le_bytes());
        payload.extend_from_slice(&[
            cfg.border_color.r,
            cfg.border_color.g,
            cfg.border_color.b,
            cfg.border_color.a,
        ]);
        payload.extend_from_slice(&frame.width.to_le_bytes());
        payload.extend_from_slice(&frame.height.to_le_bytes());
        payload.extend_from_slice(&(tight.len() as u32).to_le_bytes());
        payload.extend_from_slice(&tight);
    }

    writer.write_all(&(frame_index as u64).to_le_bytes())?;
    writer.write_all(&[count as u8])?;
    writer.write_all(&(payload.len() as u32).to_le_bytes())?;
    writer.write_all(&payload)?;
    Ok(WEBCAM_RECORD_HEADER_LEN + payload.len() as u64)
}

/// Scan the optional `webcam_000.spool` headers in O(N) seeks without reading pixel data.
pub(crate) fn scan_webcam_spool_index(
    path: &Path,
) -> Result<HashMap<usize, u64>, RecorderError> {
    let mut index = HashMap::new();
    if !path.is_file() {
        return Ok(index);
    }
    let mut file = File::open(path)?;
    let file_len = file.metadata()?.len();
    if file_len < WEBCAM_SPOOL_MAGIC.len() as u64 {
        return Ok(index);
    }
    let mut magic = [0u8; 8];
    if file.read_exact(&mut magic).is_err() || &magic != WEBCAM_SPOOL_MAGIC {
        return Ok(index);
    }

    let mut offset = WEBCAM_SPOOL_MAGIC.len() as u64;
    let mut hdr = [0u8; 13];
    while offset.saturating_add(WEBCAM_RECORD_HEADER_LEN) <= file_len {
        if file.read_exact(&mut hdr).is_err() {
            break;
        }
        let frame_idx = u64::from_le_bytes(hdr[0..8].try_into().unwrap()) as usize;
        let _cam_count = hdr[8];
        let payload_len = u32::from_le_bytes(hdr[9..13].try_into().unwrap()) as u64;
        let next_offset = offset
            .saturating_add(WEBCAM_RECORD_HEADER_LEN)
            .saturating_add(payload_len);
        if next_offset > file_len {
            break;
        }
        index.insert(frame_idx, offset);
        offset = next_offset;
        file.seek(SeekFrom::Start(offset))?;
    }
    Ok(index)
}

/// O(1) seek and decode a single video frame's webcam PiP record from `webcam_000.spool`.
pub(crate) fn read_webcam_spool_record(
    file: &mut File,
    byte_offset: u64,
) -> Result<Vec<(WebcamOverlayConfig, RgbaFrame)>, RecorderError> {
    file.seek(SeekFrom::Start(byte_offset))?;
    let mut hdr = [0u8; 13];
    file.read_exact(&mut hdr)?;
    let cam_count = hdr[8] as usize;
    let payload_len = u32::from_le_bytes(hdr[9..13].try_into().unwrap()) as usize;
    let mut payload = vec![0u8; payload_len];
    file.read_exact(&mut payload)?;

    let mut pos = 0usize;
    let mut out = Vec::with_capacity(cam_count.min(2));
    for _ in 0..cam_count.min(2) {
        let take = |pos: &mut usize, n: usize| -> Result<&[u8], RecorderError> {
            let end = pos.saturating_add(n);
            if end > payload.len() {
                return Err(RecorderError::InvalidState(
                    "truncated webcam spool record".into(),
                ));
            }
            let slice = &payload[*pos..end];
            *pos = end;
            Ok(slice)
        };

        let id_len = u32::from_le_bytes(take(&mut pos, 4)?.try_into().unwrap()) as usize;
        let device_id = String::from_utf8_lossy(take(&mut pos, id_len)?).into_owned();
        let enabled = take(&mut pos, 1)?[0] != 0;
        let x = i32::from_le_bytes(take(&mut pos, 4)?.try_into().unwrap());
        let y = i32::from_le_bytes(take(&mut pos, 4)?.try_into().unwrap());
        let bw = u32::from_le_bytes(take(&mut pos, 4)?.try_into().unwrap());
        let bh = u32::from_le_bytes(take(&mut pos, 4)?.try_into().unwrap());
        let shape_tag = take(&mut pos, 1)?[0];
        let p0 = f32::from_le_bytes(take(&mut pos, 4)?.try_into().unwrap());
        let p1 = f32::from_le_bytes(take(&mut pos, 4)?.try_into().unwrap());
        let shape = if shape_tag == 1 {
            WebcamShape::Circle {
                pan_x: p0,
                pan_y: p1,
            }
        } else {
            WebcamShape::Rectangle { corner_radius: p0 }
        };
        let rotation_steps = take(&mut pos, 1)?[0];
        let mirror_horizontal = take(&mut pos, 1)?[0] != 0;
        let border_width = f32::from_le_bytes(take(&mut pos, 4)?.try_into().unwrap());
        let bc = take(&mut pos, 4)?;
        let border_color = RgbaColor::rgba(bc[0], bc[1], bc[2], bc[3]);

        let fw = u32::from_le_bytes(take(&mut pos, 4)?.try_into().unwrap());
        let fh = u32::from_le_bytes(take(&mut pos, 4)?.try_into().unwrap());
        let rgba_len = u32::from_le_bytes(take(&mut pos, 4)?.try_into().unwrap()) as usize;
        let rgba = take(&mut pos, rgba_len)?.to_vec();
        if let Some(frame) = RgbaFrame::from_vec(fw, fh, fw * 4, rgba) {
            out.push((
                WebcamOverlayConfig {
                    device_id,
                    enabled,
                    bounds: PhysicalRect::new(x, y, bw, bh),
                    shape,
                    rotation_steps,
                    mirror_horizontal,
                    border_width,
                    border_color,
                },
                frame,
            ));
        }
    }
    Ok(out)
}
