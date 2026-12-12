//! Local 100% offline Privacy Auto-Mosaic Detector powering PixPin Tool #8 (`Shift+[`).
//!
//! Detects:
//! - Chinese mobile/landline & international phone numbers, Chinese 18-digit ID & bank card numbers
//! - Email addresses
//! - IPv4 (validated octets) & IPv6 addresses
//! - URLs (`http(s)://`, `www.`, common TLD domains)
//! - Social handles (`@user`) & chat header/sender nicknames (with `group_key` sync grouping)
//! - QR codes & industrial barcodes (passed in from `scan_barcodes`)
//! - Square/circular chat avatar regions adjacent to text blocks (with perceptual hash clustering
//!   so repeated avatars of the same user share an identical `group_key` for Sync Operation).

use core_types::annotation::{PrivacyDetection, PrivacyKind};
use core_types::{BarcodeResult, OcrLine, OcrResult, RectF, RgbaFrame};
use regex::Regex;
use std::collections::HashMap;
use std::sync::OnceLock;

struct PrivacyRegexes {
    email: Regex,
    url: Regex,
    bare_domain: Regex,
    ipv4: Regex,
    ipv6: Regex,
    cn_mobile: Regex,
    cn_landline: Regex,
    intl_phone: Regex,
    cn_id: Regex,
    bank_card: Regex,
    at_handle: Regex,
    timestamp: Regex,
}

fn regexes() -> &'static PrivacyRegexes {
    static RE: OnceLock<PrivacyRegexes> = OnceLock::new();
    RE.get_or_init(|| PrivacyRegexes {
        email: Regex::new(r"(?i)\b[A-Z0-9._%+\-]+@[A-Z0-9.\-]+\.[A-Z]{2,24}\b").unwrap(),
        url: Regex::new(r#"(?i)\b(?:https?://|ftp://|www\.)[^\s<>"'，。！？；：）】\]]+"#).unwrap(),
        bare_domain: Regex::new(
            r"(?i)\b(?:[a-z0-9](?:[a-z0-9\-]{0,61}[a-z0-9])?\.)+(?:com|cn|net|org|io|dev|ai|app|co|gov|edu|me|xyz|top|cc|tv|uk|jp|de|fr)\b(?:/[^\s<>]*)?",
        )
        .unwrap(),
        ipv4: Regex::new(
            r"\b(?:(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)\.){3}(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)(?::\d{1,5})?\b",
        )
        .unwrap(),
        ipv6: Regex::new(
            r"(?i)(?:\b(?:[0-9a-f]{1,4}:){2,7}[0-9a-f]{1,4}\b|\b(?:[0-9a-f]{1,4}:){1,6}:[0-9a-f]{1,4}\b|\b::(?:[0-9a-f]{1,4}:){0,5}[0-9a-f]{1,4}\b)",
        )
        .unwrap(),
        cn_mobile: Regex::new(r"(?:\+?86[-\s]?)?1[3-9]\d[-\s]?\d{4}[-\s]?\d{4}\b").unwrap(),
        cn_landline: Regex::new(r"\b0\d{2,3}[-\s]\d{7,8}\b").unwrap(),
        intl_phone: Regex::new(
            r"\+\d{1,3}[-\s.]?\(?\d{1,4}\)?[-\s.]?\d{3,4}[-\s.]?\d{3,4}\b",
        )
        .unwrap(),
        cn_id: Regex::new(r"\b[1-9]\d{5}(?:19|20)\d{2}(?:0[1-9]|1[0-2])(?:0[1-9]|[12]\d|3[01])\d{3}[\dXx]\b")
            .unwrap(),
        bank_card: Regex::new(r"\b(?:\d{4}[-\s]?){3}\d{4,7}\b").unwrap(),
        at_handle: Regex::new(r"@[A-Za-z0-9_\-\.\u{4e00}-\u{9fff}]{2,32}").unwrap(),
        timestamp: Regex::new(
            r"(?:\b\d{1,2}:\d{2}(?::\d{2})?(?:\s?[AaPp][Mm])?\b|昨天|今天|刚刚|前天|\d+分钟前|\d+小时前)",
        )
        .unwrap(),
    })
}

/// Detects all local offline privacy regions across OCR text, barcodes/QRs, and frame avatars.
pub fn detect_privacy_regions(
    frame: &RgbaFrame,
    ocr: &OcrResult,
    barcodes: &[BarcodeResult],
) -> Vec<PrivacyDetection> {
    let re = regexes();
    let mut raw: Vec<PrivacyDetection> = Vec::new();

    // Collect all lines in reading order.
    let all_lines: Vec<&OcrLine> = ocr.blocks.iter().flat_map(|b| b.lines.iter()).collect();

    // 1. QR codes & barcodes.
    for bc in barcodes {
        raw.push(PrivacyDetection {
            id: 0,
            kind: PrivacyKind::QrCode,
            bounds: bc.bounds,
            group_key: Some(format!("qr:{}", bc.payload.trim())),
            masked: true,
        });
    }

    // Track repeated short candidate sender lines for chat-log nickname heuristic.
    let mut short_line_counts: HashMap<String, usize> = HashMap::new();
    for line in &all_lines {
        let trimmed = line.text.trim();
        if is_plausible_nickname_candidate(trimmed, re) {
            *short_line_counts
                .entry(trimmed.to_ascii_lowercase())
                .or_insert(0) += 1;
        }
    }

    // 2. Detect chat avatars adjacent to OCR lines/blocks (also informs sender-nickname heuristic!).
    let avatars = detect_chat_avatars(frame, ocr);
    for av in &avatars {
        raw.push(av.clone());
    }

    // 3. Textual PII detection per OCR line.
    for (idx, line) in all_lines.iter().enumerate() {
        let text = line.text.as_str();
        if text.trim().is_empty() {
            continue;
        }

        // Track byte ranges already claimed by higher-specificity detectors (e.g. email vs @handle/domain).
        let mut email_ranges: Vec<(usize, usize)> = Vec::new();
        let mut url_ranges: Vec<(usize, usize)> = Vec::new();

        // 3a. Email addresses.
        for m in re.email.find_iter(text) {
            email_ranges.push((m.start(), m.end()));
            let bounds = span_bounds(line, m.start(), m.end());
            raw.push(PrivacyDetection {
                id: 0,
                kind: PrivacyKind::Email,
                bounds,
                group_key: Some(format!("email:{}", m.as_str().to_ascii_lowercase())),
                masked: true,
            });
        }

        // 3b. Explicit URLs (`http://`, `https://`, `www.`).
        for m in re.url.find_iter(text) {
            if overlaps_any(m.start(), m.end(), &email_ranges) {
                continue;
            }
            url_ranges.push((m.start(), m.end()));
            let bounds = span_bounds(line, m.start(), m.end());
            raw.push(PrivacyDetection {
                id: 0,
                kind: PrivacyKind::Url,
                bounds,
                group_key: Some(format!("url:{}", normalize_url_key(m.as_str()))),
                masked: true,
            });
        }

        // 3c. Bare domains (skip if inside email or explicit URL).
        for m in re.bare_domain.find_iter(text) {
            if overlaps_any(m.start(), m.end(), &email_ranges)
                || overlaps_any(m.start(), m.end(), &url_ranges)
            {
                continue;
            }
            url_ranges.push((m.start(), m.end()));
            let bounds = span_bounds(line, m.start(), m.end());
            raw.push(PrivacyDetection {
                id: 0,
                kind: PrivacyKind::Url,
                bounds,
                group_key: Some(format!("url:{}", normalize_url_key(m.as_str()))),
                masked: true,
            });
        }

        // 3d. IPv4 & IPv6 addresses.
        let mut ip_ranges: Vec<(usize, usize)> = Vec::new();
        for m in re.ipv4.find_iter(text) {
            if overlaps_any(m.start(), m.end(), &url_ranges) {
                continue;
            }
            ip_ranges.push((m.start(), m.end()));
            let bounds = span_bounds(line, m.start(), m.end());
            raw.push(PrivacyDetection {
                id: 0,
                kind: PrivacyKind::IpAddress,
                bounds,
                group_key: Some(format!("ip:{}", m.as_str().to_ascii_lowercase())),
                masked: true,
            });
        }
        for m in re.ipv6.find_iter(text) {
            if overlaps_any(m.start(), m.end(), &url_ranges)
                || overlaps_any(m.start(), m.end(), &ip_ranges)
            {
                continue;
            }
            // Reject simple HH:MM:SS timestamps like "12:34:56".
            let s = m.as_str();
            if !s.contains("::") && s.split(':').count() <= 3 && s.chars().all(|c| c.is_ascii_digit() || c == ':') {
                continue;
            }
            ip_ranges.push((m.start(), m.end()));
            let bounds = span_bounds(line, m.start(), m.end());
            raw.push(PrivacyDetection {
                id: 0,
                kind: PrivacyKind::IpAddress,
                bounds,
                group_key: Some(format!("ip:{}", s.to_ascii_lowercase())),
                masked: true,
            });
        }

        // 3e. Sensitive ID & Bank Card numbers (checked before phones so 18-digit ID isn't split into a phone!).
        let mut numeric_ranges: Vec<(usize, usize)> = Vec::new();
        for m in re.cn_id.find_iter(text) {
            if validate_cn_id_checksum(m.as_str()) {
                numeric_ranges.push((m.start(), m.end()));
                let bounds = span_bounds(line, m.start(), m.end());
                raw.push(PrivacyDetection {
                    id: 0,
                    kind: PrivacyKind::Phone,
                    bounds,
                    group_key: Some(format!("id:{}", m.as_str().to_ascii_uppercase())),
                    masked: true,
                });
            }
        }
        for m in re.bank_card.find_iter(text) {
            if overlaps_any(m.start(), m.end(), &numeric_ranges) {
                continue;
            }
            let digits: String = m.as_str().chars().filter(|c| c.is_ascii_digit()).collect();
            if (16..=19).contains(&digits.len()) && luhn_valid(&digits) {
                numeric_ranges.push((m.start(), m.end()));
                let bounds = span_bounds(line, m.start(), m.end());
                raw.push(PrivacyDetection {
                    id: 0,
                    kind: PrivacyKind::Phone,
                    bounds,
                    group_key: Some(format!("bank:{digits}")),
                    masked: true,
                });
            }
        }

        // 3f. Phone numbers (Chinese mobile, international, Chinese landline).
        for pat in [&re.cn_mobile, &re.intl_phone, &re.cn_landline] {
            for m in pat.find_iter(text) {
                if overlaps_any(m.start(), m.end(), &numeric_ranges)
                    || overlaps_any(m.start(), m.end(), &url_ranges)
                    || overlaps_any(m.start(), m.end(), &ip_ranges)
                {
                    continue;
                }
                // Guard against matching sub-slice of a longer digit string.
                let before_digit = text[..m.start()]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_ascii_digit());
                let after_digit = text[m.end()..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_digit());
                if before_digit || after_digit {
                    continue;
                }
                numeric_ranges.push((m.start(), m.end()));
                let digits: String = m.as_str().chars().filter(|c| c.is_ascii_digit()).collect();
                let bounds = span_bounds(line, m.start(), m.end());
                raw.push(PrivacyDetection {
                    id: 0,
                    kind: PrivacyKind::Phone,
                    bounds,
                    group_key: Some(format!("phone:{digits}")),
                    masked: true,
                });
            }
        }

        // 3g. Social `@handle` mentions (excluding `@domain` inside emails).
        let mut handle_ranges: Vec<(usize, usize)> = Vec::new();
        for m in re.at_handle.find_iter(text) {
            if overlaps_any(m.start(), m.end(), &email_ranges) {
                continue;
            }
            // Ensure `@` isn't preceded by an alphanumeric char (which would be an email local-part).
            if text[..m.start()]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
            {
                continue;
            }
            handle_ranges.push((m.start(), m.end()));
            let handle = m.as_str().trim_end_matches('.');
            let bounds = span_bounds(line, m.start(), m.start() + handle.len());
            raw.push(PrivacyDetection {
                id: 0,
                kind: PrivacyKind::Nickname,
                bounds,
                group_key: Some(format!("nick:{}", handle.to_ascii_lowercase())),
                masked: true,
            });
        }

        // 3h. Chat header / sender nickname heuristics:
        //  (i) "SenderName 14:32" or "SenderName 昨天 10:20"
        if let Some(ts) = re.timestamp.find(text) {
            let prefix = text[..ts.start()].trim();
            if !prefix.is_empty()
                && !overlaps_any(0, ts.start(), &handle_ranges)
                && is_plausible_nickname_candidate(prefix, re)
            {
                let start_off = text.find(prefix).unwrap_or(0);
                let bounds = span_bounds(line, start_off, start_off + prefix.len());
                raw.push(PrivacyDetection {
                    id: 0,
                    kind: PrivacyKind::Nickname,
                    bounds,
                    group_key: Some(format!("nick:{}", prefix.to_ascii_lowercase())),
                    masked: true,
                });
                continue;
            }
        }

        //  (ii) Short sender line directly beside a detected chat avatar OR repeated >= 2 times
        //       above a message line in a multi-message chat log.
        let trimmed = text.trim();
        if handle_ranges.is_empty()
            && email_ranges.is_empty()
            && url_ranges.is_empty()
            && numeric_ranges.is_empty()
            && is_plausible_nickname_candidate(trimmed, re)
        {
            let near_avatar = avatars.iter().any(|av| is_line_next_to_avatar(line.bounds, av.bounds));
            let repeated_sender = short_line_counts
                .get(&trimmed.to_ascii_lowercase())
                .copied()
                .unwrap_or(0)
                >= 2;
            let followed_by_message = all_lines.get(idx + 1).is_some_and(|next| {
                let dy = next.bounds.y - line.bounds.bottom();
                dy >= -2.0
                    && dy <= line.bounds.height.max(12.0) * 1.8
                    && (next.bounds.x - line.bounds.x).abs() <= line.bounds.height.max(12.0) * 3.0
                    && next.text.trim() != trimmed
            });

            if near_avatar || (repeated_sender && followed_by_message) {
                raw.push(PrivacyDetection {
                    id: 0,
                    kind: PrivacyKind::Nickname,
                    bounds: line.bounds,
                    group_key: Some(format!("nick:{}", trimmed.to_ascii_lowercase())),
                    masked: true,
                });
            }
        }
    }

    finalize_detections(raw)
}

fn overlaps_any(start: usize, end: usize, ranges: &[(usize, usize)]) -> bool {
    ranges.iter().any(|&(s, e)| start < e && end > s)
}

fn normalize_url_key(url: &str) -> String {
    let mut s = url.trim().to_ascii_lowercase();
    for prefix in ["https://", "http://", "www."] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.to_string();
        }
    }
    s.trim_end_matches('/').to_string()
}

fn is_plausible_nickname_candidate(s: &str, re: &PrivacyRegexes) -> bool {
    let trimmed = s.trim();
    let char_count = trimmed.chars().count();
    if !(2..=24).contains(&char_count) {
        return false;
    }
    if trimmed.contains(['/', '\\', '=', '{', '}', ';']) {
        return false;
    }
    // Reject strings ending with sentence punctuation (normal chat prose, not a username).
    if trimmed
        .chars()
        .last()
        .is_some_and(|c| matches!(c, '.' | '!' | '?' | '。' | '！' | '？' | ',' | '，'))
    {
        return false;
    }
    // Must contain at least one letter or CJK char.
    if !trimmed.chars().any(|c| c.is_alphabetic()) {
        return false;
    }
    if re.email.is_match(trimmed)
        || re.url.is_match(trimmed)
        || re.ipv4.is_match(trimmed)
        || re.cn_mobile.is_match(trimmed)
    {
        return false;
    }
    true
}

fn validate_cn_id_checksum(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() != 18 {
        return false;
    }
    const WEIGHTS: [u32; 17] = [7, 9, 10, 5, 8, 4, 2, 1, 6, 3, 7, 9, 10, 5, 8, 4, 2];
    const CHECK: [u8; 11] = [b'1', b'0', b'X', b'9', b'8', b'7', b'6', b'5', b'4', b'3', b'2'];
    let mut sum = 0u32;
    for i in 0..17 {
        if !bytes[i].is_ascii_digit() {
            return false;
        }
        sum += (bytes[i] - b'0') as u32 * WEIGHTS[i];
    }
    let expected = CHECK[(sum % 11) as usize];
    bytes[17].to_ascii_uppercase() == expected
}

fn luhn_valid(digits: &str) -> bool {
    let mut sum = 0u32;
    let mut double = false;
    for b in digits.bytes().rev() {
        if !b.is_ascii_digit() {
            return false;
        }
        let mut d = (b - b'0') as u32;
        if double {
            d *= 2;
            if d > 9 {
                d -= 9;
            }
        }
        sum += d;
        double = !double;
    }
    sum.is_multiple_of(10)
}

/// Computes a tight bounding rectangle for a matched byte span `[start..end]` inside `line`,
/// using word bounding boxes when available or weighted character interpolation otherwise.
fn span_bounds(line: &OcrLine, start: usize, end: usize) -> RectF {
    let total_len = line.text.len();
    if total_len == 0 || start >= end || end > total_len {
        return line.bounds;
    }

    // If word boxes exist, align words sequentially against `line.text` and union overlapping word boxes.
    if !line.words.is_empty() {
        let mut cursor = 0usize;
        let mut matched_box: Option<RectF> = None;
        for w in &line.words {
            if let Some(rel) = line.text[cursor..].find(&w.text) {
                let ws = cursor + rel;
                let we = ws + w.text.len();
                cursor = we;
                if ws < end && we > start {
                    // Sub-slice within a single word if match is strictly narrower than the word.
                    let wb = if start > ws || end < we {
                        interpolate_subrect(
                            w.bounds,
                            &w.text,
                            start.saturating_sub(ws),
                            end.min(we).saturating_sub(ws),
                        )
                    } else {
                        w.bounds
                    };
                    matched_box = Some(match matched_box {
                        Some(acc) => acc.union(wb),
                        None => wb,
                    });
                }
            }
        }
        if let Some(b) = matched_box {
            return b;
        }
    }

    interpolate_subrect(line.bounds, &line.text, start, end)
}

fn char_visual_weight(c: char) -> f32 {
    if c.is_ascii() {
        if c == ' ' || c == 'i' || c == 'l' || c == '1' || c == '.' || c == ':' {
            0.55
        } else {
            1.0
        }
    } else {
        1.85
    }
}

fn interpolate_subrect(rect: RectF, text: &str, byte_start: usize, byte_end: usize) -> RectF {
    let mut total_w = 0.0f32;
    let mut start_w = 0.0f32;
    let mut end_w = 0.0f32;
    for (idx, ch) in text.char_indices() {
        let w = char_visual_weight(ch);
        if idx < byte_start {
            start_w += w;
        }
        if idx < byte_end {
            end_w += w;
        }
        total_w += w;
    }
    if total_w <= 0.0 {
        return rect;
    }
    let f0 = (start_w / total_w).clamp(0.0, 1.0);
    let f1 = (end_w / total_w).clamp(f0, 1.0);
    let x = rect.x + rect.width * f0;
    let w = (rect.width * (f1 - f0)).max(6.0);
    RectF::new(x, rect.y, w, rect.height)
}

fn is_line_next_to_avatar(line: RectF, avatar: RectF) -> bool {
    let vert_overlap = (line.bottom().min(avatar.bottom() + 6.0) - line.y.max(avatar.y - 6.0)).max(0.0);
    if vert_overlap <= 0.0 {
        return false;
    }
    let gap_left = line.x - avatar.right();
    let gap_right = avatar.x - line.right();
    (gap_left >= -2.0 && gap_left <= 48.0) || (gap_right >= -2.0 && gap_right <= 48.0)
}

/// Detects square/circular chat avatars immediately left or right of OCR text blocks,
/// assigning matching `group_key` values to visually identical avatars (Sync Operation).
fn detect_chat_avatars(frame: &RgbaFrame, ocr: &OcrResult) -> Vec<PrivacyDetection> {
    if frame.width < 48 || frame.height < 48 || ocr.blocks.is_empty() {
        return Vec::new();
    }

    let bg = estimate_dominant_background(frame);
    let all_text_rects: Vec<RectF> = ocr
        .blocks
        .iter()
        .flat_map(|b| b.lines.iter().map(|l| l.bounds))
        .collect();

    let mut candidates: Vec<(RectF, [u8; 64])> = Vec::new();

    // Probe left and right of each OCR block's top line (and individual lines in case messages
    // were grouped into one block).
    let mut anchor_lines: Vec<RectF> = Vec::new();
    for block in &ocr.blocks {
        if let Some(first) = block.lines.first() {
            anchor_lines.push(first.bounds);
        }
        for line in block.lines.iter().skip(1) {
            // Also probe lines that sit below a noticeable vertical gap (new chat message).
            anchor_lines.push(line.bounds);
        }
    }

    for anchor in anchor_lines {
        let base_y = anchor.y.round() as i32;
        let line_h = anchor.height.clamp(12.0, 40.0);
        // Probe left side (incoming message) and right side (outgoing message).
        let probes = [
            // (search_x1, search_x2)
            (
                (anchor.x - 110.0).clamp(0.0, frame.width as f32) as i32,
                (anchor.x - 4.0).clamp(0.0, frame.width as f32) as i32,
            ),
            (
                (anchor.right() + 4.0).clamp(0.0, frame.width as f32) as i32,
                (anchor.right() + 110.0).clamp(0.0, frame.width as f32) as i32,
            ),
        ];

        for (sx1, sx2) in probes {
            if sx2 - sx1 < 22 {
                continue;
            }
            let sy1 = (base_y - 8).clamp(0, frame.height as i32);
            let sy2 = (base_y + (line_h * 3.2).round() as i32).clamp(0, frame.height as i32);
            if sy2 - sy1 < 22 {
                continue;
            }

            if let Some(avatar_rect) =
                find_avatar_blob_in_window(frame, bg, sx1, sy1, sx2, sy2, &all_text_rects)
            {
                let already = candidates
                    .iter()
                    .any(|(r, _)| rect_iou(*r, avatar_rect) > 0.35);
                if !already {
                    let hash = compute_avatar_fingerprint(frame, avatar_rect);
                    candidates.push((avatar_rect, hash));
                }
            }
        }
    }

    // Cluster visually identical avatars so Sync Operation links them together.
    let mut cluster_reps: Vec<[u8; 64]> = Vec::new();
    let mut detections = Vec::with_capacity(candidates.len());
    for (rect, fp) in candidates {
        let cluster_id = cluster_reps
            .iter()
            .position(|rep| fingerprint_distance(rep, &fp) <= 18)
            .unwrap_or_else(|| {
                let id = cluster_reps.len();
                cluster_reps.push(fp);
                id
            });
        detections.push(PrivacyDetection {
            id: 0,
            kind: PrivacyKind::Avatar,
            bounds: rect,
            group_key: Some(format!("avatar:{cluster_id}")),
            masked: true,
        });
    }

    detections
}

fn estimate_dominant_background(frame: &RgbaFrame) -> [u8; 3] {
    // Quantize sampled pixels across the frame to 16-level RGB buckets and pick the mode.
    let mut counts: HashMap<(u8, u8, u8), (usize, u64, u64, u64)> = HashMap::new();
    let step_x = (frame.width / 32).max(1);
    let step_y = (frame.height / 32).max(1);
    let mut y = 0;
    while y < frame.height {
        let mut x = 0;
        while x < frame.width {
            if let Some(px) = frame.pixel_at(x, y) {
                let key = (px.r >> 4, px.g >> 4, px.b >> 4);
                let entry = counts.entry(key).or_insert((0, 0, 0, 0));
                entry.0 += 1;
                entry.1 += px.r as u64;
                entry.2 += px.g as u64;
                entry.3 += px.b as u64;
            }
            x += step_x;
        }
        y += step_y;
    }
    counts
        .into_values()
        .max_by_key(|v| v.0)
        .map(|(n, r, g, b)| [(r / n as u64) as u8, (g / n as u64) as u8, (b / n as u64) as u8])
        .unwrap_or([255, 255, 255])
}

fn color_diff(a: [u8; 3], b: [u8; 3]) -> i32 {
    (a[0] as i32 - b[0] as i32).abs()
        + (a[1] as i32 - b[1] as i32).abs()
        + (a[2] as i32 - b[2] as i32).abs()
}

fn find_avatar_blob_in_window(
    frame: &RgbaFrame,
    bg: [u8; 3],
    sx1: i32,
    sy1: i32,
    sx2: i32,
    sy2: i32,
    text_rects: &[RectF],
) -> Option<RectF> {
    let w = (sx2 - sx1) as usize;
    let h = (sy2 - sy1) as usize;
    let mut mask = vec![false; w * h];

    let mut non_bg = 0usize;
    for dy in 0..h {
        let py = (sy1 as usize + dy) as u32;
        for dx in 0..w {
            let px = (sx1 as usize + dx) as u32;
            if let Some(c) = frame.pixel_at(px, py)
                && color_diff([c.r, c.g, c.b], bg) > 36
            {
                mask[dy * w + dx] = true;
                non_bg += 1;
            }
        }
    }
    if non_bg < 220 {
        return None;
    }

    // Connected-component BFS to isolate the largest cohesive avatar blob inside the search window.
    let mut visited = vec![false; w * h];
    let mut best_bbox: Option<(usize, usize, usize, usize, usize)> = None; // (min_x, min_y, max_x, max_y, area)
    let mut queue = Vec::with_capacity(256);

    for idx in 0..mask.len() {
        if !mask[idx] || visited[idx] {
            continue;
        }
        visited[idx] = true;
        queue.clear();
        queue.push(idx);
        let mut head = 0;
        let mut min_x = w;
        let mut min_y = h;
        let mut max_x = 0usize;
        let mut max_y = 0usize;
        let mut count = 0usize;

        while head < queue.len() {
            let cur = queue[head];
            head += 1;
            let cx = cur % w;
            let cy = cur / w;
            min_x = min_x.min(cx);
            min_y = min_y.min(cy);
            max_x = max_x.max(cx);
            max_y = max_y.max(cy);
            count += 1;

            let neighbors = [
                (cx.wrapping_sub(1), cy),
                (cx + 1, cy),
                (cx, cy.wrapping_sub(1)),
                (cx, cy + 1),
            ];
            for (nx, ny) in neighbors {
                if nx < w && ny < h {
                    let nidx = ny * w + nx;
                    if mask[nidx] && !visited[nidx] {
                        visited[nidx] = true;
                        queue.push(nidx);
                    }
                }
            }
        }

        if best_bbox.is_none_or(|b| count > b.4) {
            best_bbox = Some((min_x, min_y, max_x, max_y, count));
        }
    }

    let (min_x, min_y, max_x, max_y, area) = best_bbox?;
    let bw = (max_x - min_x + 1) as f32;
    let bh = (max_y - min_y + 1) as f32;
    // Avatars are typically 22..100 px square or circular.
    if !(22.0..=104.0).contains(&bw) || !(22.0..=104.0).contains(&bh) {
        return None;
    }
    let aspect = bw / bh;
    if !(0.75..=1.35).contains(&aspect) {
        return None;
    }
    // Fill ratio: circle is pi/4 ~= 0.785, rounded square ~= 0.90..1.0. Reject hollow outlines/icons.
    let fill = area as f32 / (bw * bh);
    if fill < 0.52 {
        return None;
    }

    let rect = RectF::new(sx1 as f32 + min_x as f32, sy1 as f32 + min_y as f32, bw, bh);

    // Must not overlap any recognized OCR text line significantly.
    if text_rects.iter().any(|t| rect_iou(*t, rect) > 0.1) {
        return None;
    }

    // Check internal visual richness (avatars have color/gradient variation or distinct non-bg color).
    if !has_avatar_visual_energy(frame, rect) {
        return None;
    }

    Some(rect)
}

fn has_avatar_visual_energy(frame: &RgbaFrame, rect: RectF) -> bool {
    let x1 = rect.x.max(0.0) as u32;
    let y1 = rect.y.max(0.0) as u32;
    let x2 = rect.right().min(frame.width as f32) as u32;
    let y2 = rect.bottom().min(frame.height as f32) as u32;
    if x2 <= x1 + 4 || y2 <= y1 + 4 {
        return false;
    }

    let mut mean_r = 0.0f32;
    let mut mean_g = 0.0f32;
    let mut mean_b = 0.0f32;
    let mut samples = Vec::new();

    for y in (y1 + 2..y2 - 2).step_by(2) {
        for x in (x1 + 2..x2 - 2).step_by(2) {
            if let Some(c) = frame.pixel_at(x, y) {
                mean_r += c.r as f32;
                mean_g += c.g as f32;
                mean_b += c.b as f32;
                samples.push((c.r, c.g, c.b));
            }
        }
    }
    if samples.is_empty() {
        return false;
    }
    let n = samples.len() as f32;
    mean_r /= n;
    mean_g /= n;
    mean_b /= n;

    let mut var = 0.0f32;
    let mut max_sat = 0u8;
    for &(r, g, b) in &samples {
        let dr = r as f32 - mean_r;
        let dg = g as f32 - mean_g;
        let db = b as f32 - mean_b;
        var += (dr * dr + dg * dg + db * db) / 3.0;
        let sat = r.max(g).max(b) - r.min(g).min(b);
        max_sat = max_sat.max(sat);
    }
    let stddev = (var / n).sqrt();
    // Accept avatars with internal detail/texture (stddev >= 8.0) OR vivid colorful monogram badges.
    stddev >= 8.0 || max_sat >= 40
}

/// Computes an 8×8 quantized luminance+chroma fingerprint for perceptual avatar sync clustering.
fn compute_avatar_fingerprint(frame: &RgbaFrame, rect: RectF) -> [u8; 64] {
    let mut fp = [0u8; 64];
    for gy in 0..8 {
        let py = (rect.y + ((gy as f32 + 0.5) / 8.0) * rect.height)
            .clamp(0.0, (frame.height - 1) as f32) as u32;
        for gx in 0..8 {
            let px = (rect.x + ((gx as f32 + 0.5) / 8.0) * rect.width)
                .clamp(0.0, (frame.width - 1) as f32) as u32;
            if let Some(c) = frame.pixel_at(px, py) {
                let luma = ((77 * c.r as u32 + 150 * c.g as u32 + 29 * c.b as u32) >> 8) as u8;
                // Pack 5 bits luma + 3 bits coarse hue dominance for fast accurate matching.
                let dom = if c.r >= c.g && c.r >= c.b {
                    1
                } else if c.g >= c.r && c.g >= c.b {
                    2
                } else {
                    3
                };
                fp[gy * 8 + gx] = (luma & 0xF8) | dom;
            }
        }
    }
    fp
}

fn fingerprint_distance(a: &[u8; 64], b: &[u8; 64]) -> u32 {
    let mut diff = 0u32;
    for i in 0..64 {
        let luma_diff = ((a[i] & 0xF8) as i32 - (b[i] & 0xF8) as i32).unsigned_abs();
        let dom_diff = u32::from((a[i] & 0x07) != (b[i] & 0x07)) * 20;
        diff += luma_diff + dom_diff;
    }
    diff / 64
}

fn rect_iou(a: RectF, b: RectF) -> f32 {
    let x1 = a.x.max(b.x);
    let y1 = a.y.max(b.y);
    let x2 = a.right().min(b.right());
    let y2 = a.bottom().min(b.bottom());
    let inter = (x2 - x1).max(0.0) * (y2 - y1).max(0.0);
    if inter <= 0.0 {
        return 0.0;
    }
    let area_a = (a.width * a.height).max(1.0);
    let area_b = (b.width * b.height).max(1.0);
    inter / (area_a + area_b - inter).max(1.0)
}

fn finalize_detections(raw: Vec<PrivacyDetection>) -> Vec<PrivacyDetection> {
    let mut deduped: Vec<PrivacyDetection> = Vec::with_capacity(raw.len());
    for det in raw {
        let duplicate = deduped
            .iter()
            .any(|e| e.kind == det.kind && rect_iou(e.bounds, det.bounds) > 0.55);
        if !duplicate {
            deduped.push(det);
        }
    }
    for (idx, det) in deduped.iter_mut().enumerate() {
        det.id = (idx + 1) as u64;
    }
    deduped
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::{BarcodeFormat, OcrBlock, OcrWord, RgbaColor};

    fn paint_circle_avatar(
        buf: &mut [u8],
        w: u32,
        cx: i32,
        cy: i32,
        radius: i32,
        primary: (u8, u8, u8),
        accent: (u8, u8, u8),
    ) {
        for y in (cy - radius)..=(cy + radius) {
            for x in (cx - radius)..=(cx + radius) {
                let dx = x - cx;
                let dy = y - cy;
                if dx * dx + dy * dy <= radius * radius {
                    let idx = ((y as u32 * w + x as u32) * 4) as usize;
                    let (r, g, b) = if dy < 0 { primary } else { accent };
                    buf[idx] = r;
                    buf[idx + 1] = g;
                    buf[idx + 2] = b;
                    buf[idx + 3] = 255;
                }
            }
        }
    }

    #[test]
    fn detects_phone_email_ip_url_nickname_sync_qr_and_avatars() {
        let w = 600u32;
        let h = 420u32;
        let mut pixels = vec![245u8; (w * h * 4) as usize];
        for px in pixels.chunks_exact_mut(4) {
            px[3] = 255;
        }

        // Paint two identical chat avatars on the left of two chat messages from the same user.
        paint_circle_avatar(&mut pixels, w, 34, 42, 18, (40, 120, 230), (220, 180, 90));
        paint_circle_avatar(&mut pixels, w, 34, 142, 18, (40, 120, 230), (220, 180, 90));
        // Paint a third distinct avatar for another user.
        paint_circle_avatar(&mut pixels, w, 34, 242, 18, (200, 50, 70), (30, 30, 30));

        let frame = RgbaFrame::from_vec(w, h, w * 4, pixels).unwrap();

        let mk_line = |text: &str, x: f32, y: f32, lw: f32, lh: f32| OcrLine {
            text: text.into(),
            bounds: RectF::new(x, y, lw, lh),
            words: vec![OcrWord {
                text: text.into(),
                bounds: RectF::new(x, y, lw, lh),
                confidence: 1.0,
            }],
            is_vertical: false,
        };

        let ocr = OcrResult {
            language_tag: "zh-Hans-CN".into(),
            image_width: w,
            image_height: h,
            blocks: vec![
                OcrBlock {
                    bounds: RectF::new(68.0, 24.0, 460.0, 70.0),
                    lines: vec![
                        mk_line("@AliceDev 14:20", 68.0, 24.0, 160.0, 20.0),
                        mk_line(
                            "Call 138-0013-8000 or alice@example.com",
                            68.0,
                            52.0,
                            420.0,
                            22.0,
                        ),
                    ],
                },
                OcrBlock {
                    bounds: RectF::new(68.0, 124.0, 480.0, 70.0),
                    lines: vec![
                        mk_line("@AliceDev 14:22", 68.0, 124.0, 160.0, 20.0),
                        mk_line(
                            "Server 192.168.1.42 and https://internal.swiftpin.dev/panel",
                            68.0,
                            152.0,
                            470.0,
                            22.0,
                        ),
                    ],
                },
                OcrBlock {
                    bounds: RectF::new(68.0, 224.0, 400.0, 55.0),
                    lines: vec![
                        mk_line("BobManager", 68.0, 224.0, 120.0, 20.0),
                        mk_line("IPv6 2001:db8::8a2e:370:7334", 68.0, 250.0, 320.0, 20.0),
                    ],
                },
            ],
        };

        let barcodes = vec![BarcodeResult {
            format: BarcodeFormat::QrCode,
            payload: "https://pay.example.com/u/123".into(),
            bounds: RectF::new(460.0, 300.0, 100.0, 100.0),
            is_url: true,
        }];

        let dets = detect_privacy_regions(&frame, &ocr, &barcodes);

        assert!(dets.iter().any(|d| d.kind == PrivacyKind::Phone));
        assert!(dets.iter().any(|d| d.kind == PrivacyKind::Email));
        assert!(dets.iter().any(|d| d.kind == PrivacyKind::Url));
        assert!(dets.iter().any(|d| d.kind == PrivacyKind::QrCode));

        // Both IPv4 and IPv6 detected.
        let ips: Vec<_> = dets
            .iter()
            .filter(|d| d.kind == PrivacyKind::IpAddress)
            .collect();
        assert_eq!(ips.len(), 2, "Expected both IPv4 and IPv6, got: {ips:?}");

        // Sync grouping for identical `@AliceDev` handles.
        let alice_nicks: Vec<_> = dets
            .iter()
            .filter(|d| {
                d.kind == PrivacyKind::Nickname
                    && d.group_key.as_deref() == Some("nick:@alicedev")
            })
            .collect();
        assert_eq!(
            alice_nicks.len(),
            2,
            "Identical @AliceDev handles must share group_key"
        );

        // Chat header nickname next to avatar detected (`BobManager`).
        assert!(dets.iter().any(|d| {
            d.kind == PrivacyKind::Nickname && d.group_key.as_deref() == Some("nick:bobmanager")
        }));

        // All 3 avatars detected, and the first two visually identical avatars share the same group_key!
        let avatars: Vec<_> = dets
            .iter()
            .filter(|d| d.kind == PrivacyKind::Avatar)
            .collect();
        assert_eq!(avatars.len(), 3, "Expected 3 avatars, got: {avatars:?}");
        assert_eq!(
            avatars[0].group_key, avatars[1].group_key,
            "Identical avatars must share the same sync group_key"
        );
        assert_ne!(
            avatars[0].group_key, avatars[2].group_key,
            "Different avatars must get distinct sync group_keys"
        );

        // Ensure clean blank frame produces no false avatar detections.
        let blank = RgbaFrame::new_solid(200, 200, RgbaColor::WHITE);
        let empty_ocr = OcrResult::default();
        assert!(detect_privacy_regions(&blank, &empty_ocr, &[]).is_empty());
    }

    #[test]
    fn detects_international_phone_cn_id_and_bank_card_safely() {
        let blank = RgbaFrame::new_solid(500, 200, RgbaColor::WHITE);
        let mk_line = |text: &str, y: f32| OcrLine {
            text: text.into(),
            bounds: RectF::new(10.0, y, 420.0, 20.0),
            words: vec![],
            is_vertical: false,
        };
        // Valid 18-digit CN ID checksum (`11010519491231002X`) and Luhn-valid 16-digit card (`4111-1111-1111-1111`)
        let ocr = OcrResult {
            language_tag: "zh-Hans-CN".into(),
            image_width: 500,
            image_height: 200,
            blocks: vec![OcrBlock {
                bounds: RectF::new(10.0, 10.0, 420.0, 120.0),
                lines: vec![
                    mk_line("Tel: +1 (555) 234-5678 / 010-88886666", 10.0),
                    mk_line("ID: 11010519491231002X", 45.0),
                    mk_line("Card: 4111 1111 1111 1111", 80.0),
                ],
            }],
        };

        let dets = detect_privacy_regions(&blank, &ocr, &[]);
        assert!(dets.iter().any(|d| d.group_key.as_deref() == Some("id:11010519491231002X")));
        assert!(dets.iter().any(|d| d.group_key.as_deref() == Some("bank:4111111111111111")));
        let phone_count = dets
            .iter()
            .filter(|d| d.group_key.as_deref().is_some_and(|k| k.starts_with("phone:")))
            .count();
        assert_eq!(phone_count, 2, "Expected both intl phone and CN landline, got: {dets:?}");
    }
}
