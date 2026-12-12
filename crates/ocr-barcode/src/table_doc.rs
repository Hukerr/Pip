//! Table Recognition (`Shift+Q`), Structured Document Recognition (`Shift+E`),
//! and 100% spec-compliant pure-Rust OOXML `.xlsx` & `.docx` ZIP Archive Exporters (`[PRO/PAID]`).

use crate::formula::{
    latex_to_omml_element, looks_like_math_expression, normalize_ocr_math_to_latex, xml_escape,
};
use core_types::ocr::{TableAlign, TableBorderMode};
use core_types::{
    DocumentBlock, FormulaItem, OcrBlock, OcrError, OcrLine, OcrResult, RectF, RgbaFrame,
    StructuredDocument, TableCell, TableDocument,
};
use std::cmp::Ordering;
use std::fmt::Write as _;

// ============================================================================
// 1. OCR -> Editable `TableDocument` Extractor
// ============================================================================

#[derive(Debug, Clone)]
struct TokenBox {
    text: String,
    bounds: RectF,
}

#[derive(Debug, Clone)]
struct CellChunk {
    text: String,
    bounds: RectF,
}

/// Clusters OCR word X-intervals into columns and Y-intervals into rows, inferring headers,
/// spanning/merged cells, and per-cell horizontal alignment into an editable `TableDocument`.
pub fn extract_table_from_ocr(ocr: &OcrResult) -> TableDocument {
    let tokens = collect_ocr_tokens(ocr);
    if tokens.is_empty() {
        return TableDocument::default();
    }

    let median_h = compute_median_height(&tokens).max(10.0);
    let rows_tokens = cluster_tokens_into_rows(tokens, median_h);
    if rows_tokens.is_empty() {
        return TableDocument::default();
    }

    // Merge tokens within each row that are separated by normal inter-word spacing (not column gaps).
    let row_chunks: Vec<Vec<CellChunk>> = rows_tokens
        .into_iter()
        .map(|row| merge_row_tokens_into_chunks(row, median_h))
        .collect();

    // Compute overall table horizontal extent.
    let mut table_min_x = f32::INFINITY;
    let mut table_max_x = f32::NEG_INFINITY;
    for row in &row_chunks {
        for ch in row {
            table_min_x = table_min_x.min(ch.bounds.x);
            table_max_x = table_max_x.max(ch.bounds.right());
        }
    }
    let table_width = (table_max_x - table_min_x).max(1.0);

    // Discover column X-intervals from non-spanning chunks (rows with >= 2 chunks, or narrow chunks).
    let multi_chunk_rows = row_chunks.iter().filter(|r| r.len() >= 2).count();
    let mut col_candidates: Vec<(f32, f32)> = Vec::new();
    for row in &row_chunks {
        let is_wide_single = row.len() == 1 && multi_chunk_rows > 0 && row[0].bounds.width > table_width * 0.48;
        if is_wide_single {
            continue;
        }
        for ch in row {
            // Skip chunks wider than 60% of the table when multi-column rows exist (likely merged headers).
            if multi_chunk_rows > 0 && row.len() < 3 && ch.bounds.width > table_width * 0.60 {
                continue;
            }
            col_candidates.push((ch.bounds.x, ch.bounds.right()));
        }
    }
    if col_candidates.is_empty() {
        for row in &row_chunks {
            for ch in row {
                col_candidates.push((ch.bounds.x, ch.bounds.right()));
            }
        }
    }

    let columns = cluster_x_intervals(&col_candidates, median_h);
    let col_count = columns.len().max(1);
    let row_count = row_chunks.len();

    let mut table = TableDocument::new(row_count, col_count);
    table.border_mode = TableBorderMode::AllCells;

    let mut row_avg_heights = Vec::with_capacity(row_count);
    let mut has_spanning_row0 = false;

    for (r_idx, chunks) in row_chunks.iter().enumerate() {
        let avg_h = if chunks.is_empty() {
            median_h
        } else {
            chunks.iter().map(|c| c.bounds.height).sum::<f32>() / chunks.len() as f32
        };
        row_avg_heights.push(avg_h);

        for chunk in chunks {
            let (c_start, c_end) = map_chunk_to_columns(chunk.bounds, &columns);
            let span = (c_end - c_start + 1) as u32;

            // Place text into anchor cell (append if another chunk landed in the same cell).
            let cell = &mut table.rows[r_idx][c_start];
            if !cell.text.is_empty() {
                cell.text.push(' ');
            }
            cell.text.push_str(chunk.text.trim());

            if span > 1 {
                if r_idx == 0 {
                    has_spanning_row0 = true;
                }
                // Only apply horizontal merge if target range doesn't collide with existing text.
                let can_merge = (c_start + 1..=c_end).all(|c| table.rows[r_idx][c].text.is_empty());
                if can_merge {
                    table.rows[r_idx][c_start].col_span = span;
                    table.rows[r_idx][c_start].covered = false;
                    for c in (c_start + 1)..=c_end {
                        table.rows[r_idx][c] = TableCell {
                            text: String::new(),
                            row_span: 1,
                            col_span: 1,
                            covered: true,
                            align: TableAlign::Auto,
                        };
                    }
                }
            }

            // Infer alignment relative to column (or merged column span).
            let span_left = columns[c_start].0;
            let span_right = columns[c_end].1;
            let align = infer_cell_alignment(
                &table.rows[r_idx][c_start].text,
                chunk.bounds,
                span_left,
                span_right,
                span > 1,
            );
            table.rows[r_idx][c_start].align = align;
        }
    }

    // Header detection: larger row-0 font height, merged header banner, or non-numeric header over numeric body.
    let body_avg_h = if row_avg_heights.len() > 1 {
        row_avg_heights[1..].iter().sum::<f32>() / (row_avg_heights.len() - 1) as f32
    } else {
        median_h
    };
    let row0_non_numeric = table
        .rows
        .first()
        .is_some_and(|r| r.iter().filter(|c| !c.text.is_empty()).all(|c| !is_numeric_cell(&c.text)));
    let body_has_numeric = table
        .rows
        .iter()
        .skip(1)
        .flatten()
        .any(|c| is_numeric_cell(&c.text));

    table.first_row_is_header = has_spanning_row0
        || (row_count >= 2 && row_avg_heights[0] > body_avg_h * 1.12)
        || (row_count >= 2 && row0_non_numeric && body_has_numeric);

    table
}

fn collect_ocr_tokens(ocr: &OcrResult) -> Vec<TokenBox> {
    let mut tokens = Vec::new();
    for block in &ocr.blocks {
        for line in &block.lines {
            if !line.words.is_empty() {
                for w in &line.words {
                    let t = w.text.trim();
                    if !t.is_empty() {
                        tokens.push(TokenBox {
                            text: t.to_string(),
                            bounds: w.bounds,
                        });
                    }
                }
            } else {
                let t = line.text.trim();
                if !t.is_empty() {
                    tokens.push(TokenBox {
                        text: t.to_string(),
                        bounds: line.bounds,
                    });
                }
            }
        }
    }
    tokens
}

fn compute_median_height(tokens: &[TokenBox]) -> f32 {
    let mut heights: Vec<f32> = tokens
        .iter()
        .map(|t| t.bounds.height)
        .filter(|&h| h > 0.0)
        .collect();
    if heights.is_empty() {
        return 16.0;
    }
    heights.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    heights[heights.len() / 2]
}

fn cluster_tokens_into_rows(mut tokens: Vec<TokenBox>, median_h: f32) -> Vec<Vec<TokenBox>> {
    tokens.sort_by(|a, b| {
        a.bounds
            .center()
            .y
            .partial_cmp(&b.bounds.center().y)
            .unwrap_or(Ordering::Equal)
    });

    let mut rows: Vec<(f32, f32, Vec<TokenBox>)> = Vec::new(); // (min_y, max_y, items)
    for tok in tokens {
        let cy = tok.bounds.center().y;
        let placed = if let Some(last) = rows.last_mut() {
            let row_cy = (last.0 + last.1) * 0.5;
            let overlap = (last.1.min(tok.bounds.bottom()) - last.0.max(tok.bounds.y)).max(0.0);
            let min_h = (last.1 - last.0).min(tok.bounds.height).max(1.0);
            (cy - row_cy).abs() <= median_h * 0.55 || overlap >= min_h * 0.42
        } else {
            false
        };

        if placed {
            let last = rows.last_mut().unwrap();
            last.0 = last.0.min(tok.bounds.y);
            last.1 = last.1.max(tok.bounds.bottom());
            last.2.push(tok);
        } else {
            rows.push((tok.bounds.y, tok.bounds.bottom(), vec![tok]));
        }
    }

    rows.into_iter()
        .map(|(_, _, mut r)| {
            r.sort_by(|a, b| {
                a.bounds
                    .x
                    .partial_cmp(&b.bounds.x)
                    .unwrap_or(Ordering::Equal)
            });
            r
        })
        .collect()
}

fn merge_row_tokens_into_chunks(row: Vec<TokenBox>, median_h: f32) -> Vec<CellChunk> {
    let mut chunks: Vec<CellChunk> = Vec::new();
    for tok in row {
        if let Some(prev) = chunks.last_mut() {
            let gap = tok.bounds.x - prev.bounds.right();
            let avg_char_w = (prev.bounds.width / prev.text.chars().count().max(1) as f32)
                .clamp(4.0, median_h * 1.1);
            // Normal word spacing is <= ~0.85x line height; table column gaps are noticeably wider.
            let merge_threshold = (median_h * 0.95).max(avg_char_w * 1.65);
            if gap <= merge_threshold {
                if needs_cell_space(&prev.text, &tok.text) {
                    prev.text.push(' ');
                }
                prev.text.push_str(&tok.text);
                prev.bounds = prev.bounds.union(tok.bounds);
                continue;
            }
        }
        chunks.push(CellChunk {
            text: tok.text,
            bounds: tok.bounds,
        });
    }
    chunks
}

fn needs_cell_space(left: &str, right: &str) -> bool {
    let Some(lc) = left.chars().last() else {
        return false;
    };
    let Some(rc) = right.chars().next() else {
        return false;
    };
    lc.is_ascii() && rc.is_ascii() && !matches!(rc, ',' | '.' | ';' | ':' | ')' | ']' | '%')
}

fn cluster_x_intervals(intervals: &[(f32, f32)], median_h: f32) -> Vec<(f32, f32)> {
    if intervals.is_empty() {
        return Vec::new();
    }
    let mut sorted = intervals.to_vec();
    sorted.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(Ordering::Equal));

    let merge_gap = (median_h * 0.35).max(4.0);
    let mut cols: Vec<(f32, f32)> = Vec::new();
    for (x1, x2) in sorted {
        if let Some(last) = cols.last_mut()
            && x1 <= last.1 + merge_gap
        {
            last.0 = last.0.min(x1);
            last.1 = last.1.max(x2);
            continue;
        }
        cols.push((x1, x2));
    }
    cols
}

fn map_chunk_to_columns(bounds: RectF, columns: &[(f32, f32)]) -> (usize, usize) {
    if columns.is_empty() {
        return (0, 0);
    }
    let mut matched_first: Option<usize> = None;
    let mut matched_last: Option<usize> = None;

    for (ci, &(cx1, cx2)) in columns.iter().enumerate() {
        let col_w = (cx2 - cx1).max(1.0);
        let overlap = (bounds.right().min(cx2) - bounds.x.max(cx1)).max(0.0);
        let chunk_w = bounds.width.max(1.0);
        if overlap >= col_w * 0.25 || overlap >= chunk_w * 0.35 {
            if matched_first.is_none() {
                matched_first = Some(ci);
            }
            matched_last = Some(ci);
        }
    }

    if let (Some(f), Some(l)) = (matched_first, matched_last) {
        return (f, l);
    }

    // Fallback to nearest column center.
    let cx = bounds.center().x;
    let nearest = columns
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| {
            let da = ((a.0 + a.1) * 0.5 - cx).abs();
            let db = ((b.0 + b.1) * 0.5 - cx).abs();
            da.partial_cmp(&db).unwrap_or(Ordering::Equal)
        })
        .map(|(i, _)| i)
        .unwrap_or(0);
    (nearest, nearest)
}

fn is_numeric_cell(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() {
        return false;
    }
    let stripped = t
        .trim_start_matches(['$', '¥', '€', '£', '+', '-'])
        .trim_end_matches(['%', '‰']);
    let clean = stripped.replace(',', "");
    !clean.is_empty() && clean.parse::<f64>().is_ok()
}

fn infer_cell_alignment(
    text: &str,
    chunk_bounds: RectF,
    col_left: f32,
    col_right: f32,
    is_spanning: bool,
) -> TableAlign {
    if is_spanning {
        return TableAlign::Center;
    }
    let col_w = (col_right - col_left).max(1.0);
    let left_margin = (chunk_bounds.x - col_left).max(0.0);
    let right_margin = (col_right - chunk_bounds.right()).max(0.0);

    if is_numeric_cell(text) {
        if left_margin > col_w * 0.15 && right_margin > col_w * 0.15 && (left_margin - right_margin).abs() < col_w * 0.18 {
            return TableAlign::Center;
        }
        return TableAlign::Right;
    }

    if col_w > chunk_bounds.width * 1.25 {
        if left_margin > col_w * 0.15
            && right_margin > col_w * 0.15
            && (left_margin - right_margin).abs() <= col_w * 0.2
        {
            return TableAlign::Center;
        }
        if right_margin < left_margin * 0.35 && left_margin > col_w * 0.2 {
            return TableAlign::Right;
        }
        if left_margin <= col_w * 0.15 {
            return TableAlign::Left;
        }
    }
    TableAlign::Auto
}

// ============================================================================
// 2. OCR -> `StructuredDocument` Classifier
// ============================================================================

/// Classifies OCR blocks into Headings (H1/H2/H3), Paragraphs, Bullet/Numbered Lists,
/// Inline Tables, and Formula blocks, producing a `StructuredDocument` ready for Markdown,
/// LaTeX, or DOCX export.
pub fn extract_document_from_ocr(ocr: &OcrResult) -> StructuredDocument {
    let mut doc = StructuredDocument::default();
    if ocr.blocks.is_empty() {
        return doc;
    }

    let mut all_heights: Vec<f32> = ocr
        .blocks
        .iter()
        .flat_map(|b| b.lines.iter().map(|l| l.bounds.height))
        .filter(|&h| h > 0.0)
        .collect();
    all_heights.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    let median_h = if all_heights.is_empty() {
        16.0
    } else {
        all_heights[all_heights.len() / 2]
    };

    let mut next_formula_id = 1u64;

    for block in &ocr.blocks {
        if block.lines.is_empty() {
            continue;
        }

        // 1. Inline Table detection.
        if is_tabular_block(block, median_h) {
            let sub_ocr = OcrResult {
                language_tag: ocr.language_tag.clone(),
                image_width: ocr.image_width,
                image_height: ocr.image_height,
                blocks: vec![block.clone()],
            };
            let tbl = extract_table_from_ocr(&sub_ocr);
            if tbl.row_count() >= 2 && tbl.col_count() >= 2 {
                doc.blocks.push(DocumentBlock::Table(tbl));
                continue;
            }
        }

        // 2. Standalone Formula block detection.
        let joined_raw = block
            .lines
            .iter()
            .map(|l| l.text.trim())
            .collect::<Vec<_>>()
            .join(" ");
        if block.lines.len() <= 2 && looks_like_math_expression(&joined_raw) {
            let latex = normalize_ocr_math_to_latex(&joined_raw);
            doc.blocks.push(DocumentBlock::Formula(FormulaItem {
                id: next_formula_id,
                latex,
                bounds: block.bounds,
                confidence: 0.9,
            }));
            next_formula_id += 1;
            continue;
        }

        // 3. Bullet / Ordered List detection.
        if let Some((ordered, items)) = try_parse_list_block(&block.lines) {
            if let Some(DocumentBlock::List {
                ordered: prev_ord,
                items: prev_items,
            }) = doc.blocks.last_mut()
                && *prev_ord == ordered
            {
                prev_items.extend(items);
                continue;
            }
            doc.blocks.push(DocumentBlock::List { ordered, items });
            continue;
        }

        // 4. Heading detection (H1 / H2 / H3 by relative font height & structural clues).
        let avg_h = block.lines.iter().map(|l| l.bounds.height).sum::<f32>()
            / block.lines.len() as f32;
        let ratio = avg_h / median_h.max(1.0);
        let text = join_paragraph_lines(&block.lines);
        let is_short = block.lines.len() <= 2 && text.chars().count() <= 110;
        let ends_sentence = text
            .trim_end()
            .chars()
            .last()
            .is_some_and(|c| matches!(c, '.' | '。' | ';' | '；' | ',' | '，'));

        if is_short && !ends_sentence {
            let heading_level = if ratio >= 1.50 {
                Some(1u8)
            } else if ratio >= 1.24 {
                Some(2u8)
            } else if ratio >= 1.12 || looks_like_section_heading(&text) {
                Some(3u8)
            } else {
                None
            };

            if let Some(level) = heading_level {
                if level == 1 && doc.title.is_none() {
                    doc.title = Some(text.clone());
                }
                doc.blocks.push(DocumentBlock::Heading { level, text });
                continue;
            }
        }

        // 5. Default: Paragraph block.
        if !text.is_empty() {
            doc.blocks.push(DocumentBlock::Paragraph(text));
        }
    }

    doc
}

fn is_tabular_block(block: &OcrBlock, median_h: f32) -> bool {
    if block.lines.len() < 2 {
        return false;
    }
    let mut multi_col_rows = 0usize;
    let tokens: Vec<TokenBox> = block
        .lines
        .iter()
        .flat_map(|l| {
            if !l.words.is_empty() {
                l.words
                    .iter()
                    .map(|w| TokenBox {
                        text: w.text.clone(),
                        bounds: w.bounds,
                    })
                    .collect::<Vec<_>>()
            } else {
                vec![TokenBox {
                    text: l.text.clone(),
                    bounds: l.bounds,
                }]
            }
        })
        .collect();

    let rows = cluster_tokens_into_rows(tokens, median_h);
    if rows.len() < 2 {
        return false;
    }
    for row in &rows {
        let chunks = merge_row_tokens_into_chunks(row.clone(), median_h);
        if chunks.len() >= 2 {
            multi_col_rows += 1;
        }
    }
    multi_col_rows >= 2 && multi_col_rows * 2 >= rows.len()
}

fn try_parse_list_block(lines: &[OcrLine]) -> Option<(bool, Vec<String>)> {
    let mut ordered_hits = 0usize;
    let mut unordered_hits = 0usize;
    for l in lines {
        let t = l.text.trim();
        if strip_unordered_marker(t).is_some() {
            unordered_hits += 1;
        } else if strip_ordered_marker(t).is_some() {
            ordered_hits += 1;
        }
    }
    let is_ordered = if ordered_hits > unordered_hits && ordered_hits >= 1 {
        // Guard against single numbered heading like "1. Introduction" when there's only 1 line.
        if lines.len() == 1 && ordered_hits == 1 {
            return None;
        }
        true
    } else if unordered_hits >= 1 {
        false
    } else {
        return None;
    };

    let mut items: Vec<String> = Vec::new();
    for l in lines {
        let t = l.text.trim();
        let stripped = if is_ordered {
            strip_ordered_marker(t)
        } else {
            strip_unordered_marker(t)
        };
        if let Some(body) = stripped {
            items.push(body.trim().to_string());
        } else if let Some(prev) = items.last_mut() {
            if needs_cell_space(prev, t) {
                prev.push(' ');
            }
            prev.push_str(t);
        } else {
            return None;
        }
    }
    if items.is_empty() {
        None
    } else {
        Some((is_ordered, items))
    }
}

fn strip_unordered_marker(s: &str) -> Option<&str> {
    for prefix in ["• ", "· ", "▪ ", "◦ ", "● ", "○ ", "- ", "* ", "+ ", "– ", "— "] {
        if let Some(rest) = s.strip_prefix(prefix) {
            return Some(rest);
        }
    }
    // Also accept bullet symbol immediately followed by text without space (common in CJK OCR).
    for ch in ['•', '▪', '●', '○', '◦'] {
        if let Some(rest) = s.strip_prefix(ch)
            && !rest.trim().is_empty()
        {
            return Some(rest);
        }
    }
    None
}

fn strip_ordered_marker(s: &str) -> Option<&str> {
    let bytes = s.as_bytes();
    // Patterns: "1. foo", "12) foo", "1、foo"
    let mut digits = 0usize;
    while digits < bytes.len() && bytes[digits].is_ascii_digit() {
        digits += 1;
    }
    if digits > 0 && digits <= 3 {
        let rest = &s[digits..];
        for sep in [". ", ") ", "、", "．"] {
            if let Some(body) = rest.strip_prefix(sep)
                && !body.trim().is_empty()
            {
                return Some(body);
            }
        }
    }
    // Pattern: "(1) foo"
    if let Some(after_open) = s.strip_prefix('(') {
        let mut d = 0;
        while d < after_open.len() && after_open.as_bytes()[d].is_ascii_digit() {
            d += 1;
        }
        if d > 0
            && d <= 3
            && let Some(body) = after_open[d..].strip_prefix(") ")
        {
            return Some(body);
        }
    }
    // Circled digits ①..⑩
    if let Some(first) = s.chars().next()
        && ('①'..='⑩').contains(&first)
    {
        return Some(s[first.len_utf8()..].trim_start());
    }
    None
}

fn looks_like_section_heading(text: &str) -> bool {
    let t = text.trim();
    if t.starts_with('第') && (t.contains('章') || t.contains('节')) && t.chars().count() <= 40 {
        return true;
    }
    // e.g. "1.2 Architecture Overview"
    let mut parts = t.splitn(2, ' ');
    if let (Some(num), Some(rest)) = (parts.next(), parts.next())
        && !rest.is_empty()
        && num.contains('.')
        && num.chars().all(|c| c.is_ascii_digit() || c == '.')
    {
        return true;
    }
    false
}

fn join_paragraph_lines(lines: &[OcrLine]) -> String {
    let mut out = String::new();
    for (i, line) in lines.iter().enumerate() {
        let t = line.text.trim();
        if t.is_empty() {
            continue;
        }
        if i > 0 && !out.is_empty() && needs_cell_space(&out, t) {
            out.push(' ');
        }
        out.push_str(t);
    }
    out
}

// ============================================================================
// 3. Real OOXML XLSX Exporter (`export_table_xlsx_bytes`)
// ============================================================================

/// Generates a 100% valid, Excel-compatible `.xlsx` OOXML ZIP archive from a `TableDocument`,
/// preserving merged cells (`<mergeCells>`), borders, header styling, alignment, and XML escaping.
pub fn export_table_xlsx_bytes(table: &TableDocument) -> Result<Vec<u8>, OcrError> {
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
  <Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>
</Types>"#;

    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#;

    let workbook = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="Table" sheetId="1" r:id="rId1"/>
  </sheets>
</workbook>"#;

    let workbook_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;

    // Style index mapping:
    //  borderId: 0 = none, 1 = thin all-around
    //  fontId:   0 = regular, 1 = bold header
    //  fillId:   0 = none, 1 = gray125 (required by Excel), 2 = soft header tint #EEF3F9
    //  cellXfs (16 entries):
    //    idx = (is_header as usize) * 8 + (has_border as usize) * 4 + align_code(0..3)
    //    where align_code: 0=general, 1=left, 2=center, 3=right.
    let styles = build_xlsx_styles_xml();
    let sheet1 = build_xlsx_sheet_xml(table);

    let entries: Vec<(&str, &[u8])> = vec![
        ("[Content_Types].xml", content_types.as_bytes()),
        ("_rels/.rels", root_rels.as_bytes()),
        ("xl/workbook.xml", workbook.as_bytes()),
        ("xl/_rels/workbook.xml.rels", workbook_rels.as_bytes()),
        ("xl/styles.xml", styles.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet1.as_bytes()),
    ];

    Ok(build_stored_zip(&entries))
}

fn build_xlsx_styles_xml() -> String {
    let mut xfs = String::new();
    let aligns = ["general", "left", "center", "right"];
    for is_header in 0..2 {
        for has_border in 0..2 {
            for align in aligns {
                let font_id = is_header;
                let fill_id = if is_header == 1 { 2 } else { 0 };
                let border_id = has_border;
                let _ = write!(
                    xfs,
                    r#"<xf numFmtId="0" fontId="{font_id}" fillId="{fill_id}" borderId="{border_id}" xfId="0" applyFont="1" applyFill="1" applyBorder="1" applyAlignment="1"><alignment horizontal="{align}" vertical="center" wrapText="1"/></xf>"#
                );
            }
        }
    }

    format!(
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
            r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">"#,
            r#"<fonts count="2">"#,
            r#"<font><sz val="11"/><name val="Calibri"/></font>"#,
            r#"<font><b/><sz val="11"/><name val="Calibri"/></font>"#,
            r#"</fonts>"#,
            r#"<fills count="3">"#,
            r#"<fill><patternFill patternType="none"/></fill>"#,
            r#"<fill><patternFill patternType="gray125"/></fill>"#,
            r#"<fill><patternFill patternType="solid"><fgColor rgb="FFEEF3F9"/><bgColor indexed="64"/></patternFill></fill>"#,
            r#"</fills>"#,
            r#"<borders count="2">"#,
            r#"<border><left/><right/><top/><bottom/><diagonal/></border>"#,
            r#"<border><left style="thin"><color rgb="FFD0D7DE"/></left><right style="thin"><color rgb="FFD0D7DE"/></right><top style="thin"><color rgb="FFD0D7DE"/></top><bottom style="thin"><color rgb="FFD0D7DE"/></bottom><diagonal/></border>"#,
            r#"</borders>"#,
            r#"<cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>"#,
            r#"<cellXfs count="16">{xfs}</cellXfs>"#,
            r#"</styleSheet>"#
        ),
        xfs = xfs
    )
}

fn build_xlsx_sheet_xml(table: &TableDocument) -> String {
    let row_count = table.row_count();
    let col_count = table.col_count();

    // Auto-calculate friendly column widths based on display text length.
    let mut col_widths = vec![10.0f32; col_count];
    for row in &table.rows {
        for (c_idx, cell) in row.iter().enumerate() {
            if !cell.covered && cell.col_span <= 1 && c_idx < col_count {
                let visual_len: f32 = cell
                    .text
                    .chars()
                    .map(|c| if c.is_ascii() { 1.1 } else { 2.0 })
                    .sum();
                col_widths[c_idx] = col_widths[c_idx].max((visual_len + 4.0).min(60.0));
            }
        }
    }

    let mut cols_xml = String::new();
    if col_count > 0 {
        cols_xml.push_str("<cols>");
        for (i, &w) in col_widths.iter().enumerate() {
            let col_1 = i + 1;
            let _ = write!(
                cols_xml,
                r#"<col min="{col_1}" max="{col_1}" width="{w:.1}" customWidth="1"/>"#
            );
        }
        cols_xml.push_str("</cols>");
    }

    let mut sheet_data = String::new();
    let mut merges: Vec<String> = Vec::new();

    for (r_idx, row) in table.rows.iter().enumerate() {
        let row_num = r_idx + 1;
        let _ = write!(sheet_data, r#"<row r="{row_num}">"#);
        for (c_idx, cell) in row.iter().enumerate() {
            let cell_ref = format!("{}{}", excel_col_letter(c_idx), row_num);
            let is_header = usize::from(table.first_row_is_header && r_idx == 0);
            let has_border = usize::from(match table.border_mode {
                TableBorderMode::None => false,
                TableBorderMode::AllCells => true,
                TableBorderMode::OuterOnly => {
                    r_idx == 0
                        || r_idx + 1 == row_count
                        || c_idx == 0
                        || c_idx + 1 == col_count
                }
            });
            let align_code = match cell.align {
                TableAlign::Auto => 0,
                TableAlign::Left => 1,
                TableAlign::Center => 2,
                TableAlign::Right => 3,
            };
            let style_idx = is_header * 8 + has_border * 4 + align_code;

            if cell.covered {
                // Keep empty styled cell so borders render seamlessly across merged ranges.
                let _ = write!(sheet_data, r#"<c r="{cell_ref}" s="{style_idx}"/>"#);
                continue;
            }

            if cell.row_span > 1 || cell.col_span > 1 {
                let end_r = (r_idx + cell.row_span.max(1) as usize - 1).min(row_count.saturating_sub(1)) + 1;
                let end_c = (c_idx + cell.col_span.max(1) as usize - 1).min(col_count.saturating_sub(1));
                merges.push(format!("{cell_ref}:{}{end_r}", excel_col_letter(end_c)));
            }

            let trimmed = cell.text.trim();
            if let Ok(num) = trimmed.parse::<f64>()
                && num.is_finite()
                && (!trimmed.starts_with('0') || trimmed == "0")
            {
                let _ = write!(
                    sheet_data,
                    r#"<c r="{cell_ref}" s="{style_idx}"><v>{trimmed}</v></c>"#
                );
            } else {
                let _ = write!(
                    sheet_data,
                    r#"<c r="{cell_ref}" s="{style_idx}" t="inlineStr"><is><t xml:space="preserve">{}</t></is></c>"#,
                    xml_escape(&cell.text)
                );
            }
        }
        sheet_data.push_str("</row>");
    }

    let merge_xml = if merges.is_empty() {
        String::new()
    } else {
        let mut m = format!(r#"<mergeCells count="{}">"#, merges.len());
        for r in merges {
            let _ = write!(m, r#"<mergeCell ref="{r}"/>"#);
        }
        m.push_str("</mergeCells>");
        m
    };

    format!(
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
            r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">"#,
            r#"{cols}<sheetData>{data}</sheetData>{merges}</worksheet>"#
        ),
        cols = cols_xml,
        data = sheet_data,
        merges = merge_xml
    )
}

fn excel_col_letter(mut col_zero_based: usize) -> String {
    let mut chars = Vec::new();
    loop {
        chars.push((b'A' + (col_zero_based % 26) as u8) as char);
        if col_zero_based < 26 {
            break;
        }
        col_zero_based = col_zero_based / 26 - 1;
    }
    chars.reverse();
    chars.into_iter().collect()
}

// ============================================================================
// 4. Real OOXML DOCX Exporter (`export_document_docx_bytes`)
// ============================================================================

/// Generates a 100% valid Microsoft Word `.docx` OOXML ZIP archive containing styled headings,
/// paragraphs, ordered & bulleted lists, bordered tables (with horizontal/vertical merges),
/// and editable Word OMML math equations (`<m:oMathPara><m:oMath>`).
pub fn export_document_docx_bytes(doc: &StructuredDocument) -> Result<Vec<u8>, OcrError> {
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
  <Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/>
</Types>"#;

    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;

    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>
</Relationships>"#;

    let styles_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:style w:type="paragraph" w:default="1" w:styleId="Normal">
    <w:name w:val="Normal"/>
    <w:rPr><w:rFonts w:ascii="Calibri" w:hAnsi="Calibri" w:eastAsia="Microsoft YaHei"/><w:sz w:val="22"/></w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading1">
    <w:name w:val="heading 1"/>
    <w:basedOn w:val="Normal"/>
    <w:pPr><w:spacing w:before="240" w:after="120"/></w:pPr>
    <w:rPr><w:b/><w:color w:val="1F4E79"/><w:sz w:val="36"/></w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading2">
    <w:name w:val="heading 2"/>
    <w:basedOn w:val="Normal"/>
    <w:pPr><w:spacing w:before="200" w:after="80"/></w:pPr>
    <w:rPr><w:b/><w:color w:val="2E75B6"/><w:sz w:val="30"/></w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading3">
    <w:name w:val="heading 3"/>
    <w:basedOn w:val="Normal"/>
    <w:pPr><w:spacing w:before="160" w:after="60"/></w:pPr>
    <w:rPr><w:b/><w:color w:val="404040"/><w:sz w:val="26"/></w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="ListParagraph">
    <w:name w:val="List Paragraph"/>
    <w:basedOn w:val="Normal"/>
    <w:pPr><w:ind w:left="720"/></w:pPr>
  </w:style>
</w:styles>"#;

    let numbering_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:abstractNum w:abstractNumId="0">
    <w:lvl w:ilvl="0">
      <w:start w:val="1"/>
      <w:numFmt w:val="bullet"/>
      <w:lvlText w:val="•"/>
      <w:lvlJc w:val="left"/>
      <w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr>
    </w:lvl>
  </w:abstractNum>
  <w:abstractNum w:abstractNumId="1">
    <w:lvl w:ilvl="0">
      <w:start w:val="1"/>
      <w:numFmt w:val="decimal"/>
      <w:lvlText w:val="%1."/>
      <w:lvlJc w:val="left"/>
      <w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr>
    </w:lvl>
  </w:abstractNum>
  <w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>
  <w:num w:numId="2"><w:abstractNumId w:val="1"/></w:num>
</w:numbering>"#;

    let document_xml = build_docx_document_xml(doc);

    let entries: Vec<(&str, &[u8])> = vec![
        ("[Content_Types].xml", content_types.as_bytes()),
        ("_rels/.rels", root_rels.as_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes()),
        ("word/styles.xml", styles_xml.as_bytes()),
        ("word/numbering.xml", numbering_xml.as_bytes()),
        ("word/document.xml", document_xml.as_bytes()),
    ];

    Ok(build_stored_zip(&entries))
}

fn build_docx_document_xml(doc: &StructuredDocument) -> String {
    let mut body = String::new();

    for block in &doc.blocks {
        match block {
            DocumentBlock::Heading { level, text } => {
                let style = match (*level).clamp(1, 3) {
                    1 => "Heading1",
                    2 => "Heading2",
                    _ => "Heading3",
                };
                let _ = write!(
                    body,
                    r#"<w:p><w:pPr><w:pStyle w:val="{style}"/></w:pPr><w:r><w:t xml:space="preserve">{}</w:t></w:r></w:p>"#,
                    xml_escape(text)
                );
            }
            DocumentBlock::Paragraph(text) => {
                body.push_str("<w:p><w:r>");
                for (i, seg) in text.split('\n').enumerate() {
                    if i > 0 {
                        body.push_str("<w:br/>");
                    }
                    let _ = write!(
                        body,
                        r#"<w:t xml:space="preserve">{}</w:t>"#,
                        xml_escape(seg)
                    );
                }
                body.push_str("</w:r></w:p>");
            }
            DocumentBlock::List { ordered, items } => {
                let num_id = if *ordered { 2 } else { 1 };
                for item in items {
                    let _ = write!(
                        body,
                        r#"<w:p><w:pPr><w:pStyle w:val="ListParagraph"/><w:numPr><w:ilvl w:val="0"/><w:numId w:val="{num_id}"/></w:numPr></w:pPr><w:r><w:t xml:space="preserve">{}</w:t></w:r></w:p>"#,
                        xml_escape(item)
                    );
                }
            }
            DocumentBlock::Table(tbl) => {
                render_docx_table(tbl, &mut body);
            }
            DocumentBlock::Formula(f) => {
                let omath = latex_to_omml_element(&f.latex);
                let _ = write!(body, "<w:p><m:oMathPara>{omath}</m:oMathPara></w:p>");
            }
            DocumentBlock::Image {
                caption,
                asset_name,
                ..
            } => {
                let label = if caption.trim().is_empty() {
                    format!("[Image: {asset_name}]")
                } else {
                    format!("[Image: {caption} ({asset_name})]")
                };
                let _ = write!(
                    body,
                    r#"<w:p><w:r><w:rPr><w:i/></w:rPr><w:t xml:space="preserve">{}</w:t></w:r></w:p>"#,
                    xml_escape(&label)
                );
            }
        }
    }

    if body.is_empty() {
        body.push_str("<w:p/>");
    }

    format!(
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" "#,
            r#"xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math" "#,
            r#"xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">"#,
            r#"<w:body>{body}<w:sectPr><w:pgSz w:w="11906" w:h="16838"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440"/></w:sectPr></w:body></w:document>"#
        ),
        body = body
    )
}

fn render_docx_table(tbl: &TableDocument, out: &mut String) {
    let cols = tbl.col_count();
    if cols == 0 || tbl.row_count() == 0 {
        return;
    }
    let col_twips = (9026 / cols.max(1)).max(720);

    out.push_str("<w:tbl><w:tblPr><w:tblW w:w=\"9026\" w:type=\"dxa\"/>");
    match tbl.border_mode {
        TableBorderMode::None => {
            out.push_str(r#"<w:tblBorders><w:top w:val="none"/><w:left w:val="none"/><w:bottom w:val="none"/><w:right w:val="none"/><w:insideH w:val="none"/><w:insideV w:val="none"/></w:tblBorders>"#);
        }
        TableBorderMode::OuterOnly => {
            out.push_str(r#"<w:tblBorders><w:top w:val="single" w:sz="4" w:color="BFBFBF"/><w:left w:val="single" w:sz="4" w:color="BFBFBF"/><w:bottom w:val="single" w:sz="4" w:color="BFBFBF"/><w:right w:val="single" w:sz="4" w:color="BFBFBF"/><w:insideH w:val="none"/><w:insideV w:val="none"/></w:tblBorders>"#);
        }
        TableBorderMode::AllCells => {
            out.push_str(r#"<w:tblBorders><w:top w:val="single" w:sz="4" w:color="BFBFBF"/><w:left w:val="single" w:sz="4" w:color="BFBFBF"/><w:bottom w:val="single" w:sz="4" w:color="BFBFBF"/><w:right w:val="single" w:sz="4" w:color="BFBFBF"/><w:insideH w:val="single" w:sz="4" w:color="BFBFBF"/><w:insideV w:val="single" w:sz="4" w:color="BFBFBF"/></w:tblBorders>"#);
        }
    }
    out.push_str("</w:tblPr><w:tblGrid>");
    for _ in 0..cols {
        let _ = write!(out, r#"<w:gridCol w:w="{col_twips}"/>"#);
    }
    out.push_str("</w:tblGrid>");

    for (r_idx, row) in tbl.rows.iter().enumerate() {
        out.push_str("<w:tr>");
        let is_header = tbl.first_row_is_header && r_idx == 0;
        let mut c_idx = 0usize;
        while c_idx < row.len() {
            let cell = &row[c_idx];
            if cell.covered {
                // If horizontally covered by a preceding cell in the same row, skip emitting a `<w:tc>`.
                // If vertically covered by an earlier row's `row_span > 1`, emit `<w:tc>` with `<w:vMerge/>`.
                let vertically_covered = is_vertically_covered(tbl, r_idx, c_idx);
                if vertically_covered {
                    let _ = write!(
                        out,
                        r#"<w:tc><w:tcPr><w:tcW w:w="{col_twips}" w:type="dxa"/><w:vMerge/></w:tcPr><w:p/></w:tc>"#
                    );
                }
                c_idx += 1;
                continue;
            }

            let span = cell.col_span.max(1) as usize;
            let width = col_twips * span;
            out.push_str("<w:tc><w:tcPr>");
            let _ = write!(out, r#"<w:tcW w:w="{width}" w:type="dxa"/>"#);
            if span > 1 {
                let _ = write!(out, r#"<w:gridSpan w:val="{span}"/>"#);
            }
            if cell.row_span > 1 {
                out.push_str(r#"<w:vMerge w:val="restart"/>"#);
            }
            if is_header {
                out.push_str(r#"<w:shd w:val="clear" w:color="auto" w:fill="EEF3F9"/>"#);
            }
            out.push_str("</w:tcPr><w:p>");
            let jc = match cell.align {
                TableAlign::Left => Some("left"),
                TableAlign::Center => Some("center"),
                TableAlign::Right => Some("right"),
                TableAlign::Auto => None,
            };
            if let Some(j) = jc {
                let _ = write!(out, r#"<w:pPr><w:jc w:val="{j}"/></w:pPr>"#);
            }
            out.push_str("<w:r>");
            if is_header {
                out.push_str("<w:rPr><w:b/></w:rPr>");
            }
            let _ = write!(
                out,
                r#"<w:t xml:space="preserve">{}</w:t></w:r></w:p></w:tc>"#,
                xml_escape(&cell.text)
            );
            c_idx += span;
        }
        out.push_str("</w:tr>");
    }

    out.push_str("</w:tbl>");
}

fn is_vertically_covered(tbl: &TableDocument, r: usize, c: usize) -> bool {
    for rr in (0..r).rev() {
        let cell = &tbl.rows[rr][c];
        if !cell.covered && rr + cell.row_span as usize > r {
            return true;
        }
    }
    false
}

// ============================================================================
// 5. Pure-Rust Spec-Compliant Stored ZIP Writer & Stored PNG Encoder
// ============================================================================

/// Standard IEEE 802.3 CRC-32 checksum (used by both PKZIP and PNG chunk integrity).
pub(crate) fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Builds a 100% standard PKZIP archive using method 0 (Stored) with UTF-8 filenames,
/// full IEEE CRC-32 checksums, Central Directory, and End of Central Directory record.
pub(crate) fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central_dir = Vec::new();

    for &(name, data) in entries {
        let name_bytes = name.as_bytes();
        let local_offset = out.len() as u32;
        let checksum = crc32(data);
        let size = data.len() as u32;
        let name_len = name_bytes.len() as u16;

        // Local File Header (PK\x03\x04)
        out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed: 2.0
        out.extend_from_slice(&0x0800u16.to_le_bytes()); // general purpose bit 11: UTF-8
        out.extend_from_slice(&0u16.to_le_bytes()); // compression method: 0 (Stored)
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0x5821u16.to_le_bytes()); // mod date (2024-01-01)
        out.extend_from_slice(&checksum.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes()); // compressed size
        out.extend_from_slice(&size.to_le_bytes()); // uncompressed size
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        // Central Directory File Header (PK\x01\x02)
        central_dir.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        central_dir.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central_dir.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central_dir.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // Stored
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // mod time
        central_dir.extend_from_slice(&0x5821u16.to_le_bytes()); // mod date
        central_dir.extend_from_slice(&checksum.to_le_bytes());
        central_dir.extend_from_slice(&size.to_le_bytes());
        central_dir.extend_from_slice(&size.to_le_bytes());
        central_dir.extend_from_slice(&name_len.to_le_bytes());
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // extra len
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // comment len
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // disk number start
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central_dir.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central_dir.extend_from_slice(&local_offset.to_le_bytes());
        central_dir.extend_from_slice(name_bytes);
    }

    let cd_offset = out.len() as u32;
    let cd_size = central_dir.len() as u32;
    let entry_count = entries.len() as u16;
    out.extend_from_slice(&central_dir);

    // End of Central Directory Record (PK\x05\x06)
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // disk number
    out.extend_from_slice(&0u16.to_le_bytes()); // disk with CD
    out.extend_from_slice(&entry_count.to_le_bytes());
    out.extend_from_slice(&entry_count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len

    out
}

/// Encodes an `RgbaFrame` as a valid standard PNG using uncompressed DEFLATE stored blocks
/// (zero external codec dependencies; used by optional remote VLM / LaTeX-OCR hooks).
pub(crate) fn encode_rgba_stored_png(frame: &RgbaFrame) -> Result<Vec<u8>, OcrError> {
    if frame.width == 0 || frame.height == 0 {
        return Err(OcrError::InvalidImageSize {
            width: frame.width,
            height: frame.height,
        });
    }
    let w = frame.width as usize;
    let h = frame.height as usize;
    let stride = frame.stride as usize;

    // Build raw filtered scanlines (filter byte 0 = None per row).
    let mut raw = Vec::with_capacity((w * 4 + 1) * h);
    for y in 0..h {
        raw.push(0u8);
        raw.extend_from_slice(&frame.data[y * stride..y * stride + w * 4]);
    }

    // Wrap raw scanlines in standard zlib stream (RFC 1950) with stored DEFLATE blocks (RFC 1951).
    let mut zlib = Vec::with_capacity(raw.len() + 64);
    zlib.push(0x78); // CMF: DEFLATE, 32K window
    zlib.push(0x01); // FLG: no dict, check bits valid (0x7801 % 31 == 0)
    const MAX_BLOCK: usize = 65_535;
    let mut offset = 0usize;
    while offset < raw.len() {
        let len = (raw.len() - offset).min(MAX_BLOCK);
        let is_final = offset + len >= raw.len();
        zlib.push(u8::from(is_final)); // BFINAL=0|1, BTYPE=00 (stored)
        let len16 = len as u16;
        zlib.extend_from_slice(&len16.to_le_bytes());
        zlib.extend_from_slice(&(!len16).to_le_bytes());
        zlib.extend_from_slice(&raw[offset..offset + len]);
        offset += len;
    }
    let adler = adler32(&raw);
    zlib.extend_from_slice(&adler.to_be_bytes());

    let mut png = Vec::with_capacity(zlib.len() + 128);
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&frame.width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&frame.height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 6; // color type RGBA
    ihdr[10] = 0; // compression
    ihdr[11] = 0; // filter
    ihdr[12] = 0; // interlace
    write_png_chunk(&mut png, b"IHDR", &ihdr);
    write_png_chunk(&mut png, b"IDAT", &zlib);
    write_png_chunk(&mut png, b"IEND", &[]);
    Ok(png)
}

fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65_521;
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in data {
        a = (a + byte as u32) % MOD;
        b = (b + a) % MOD;
    }
    (b << 16) | a
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(payload);
    let c = crc32(&out[start..]);
    out.extend_from_slice(&c.to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::OcrWord;
    use std::collections::HashMap;

    /// Minimal ZIP reader used in tests to verify exact PKZIP integrity, CRC-32, and XML contents.
    fn parse_stored_zip(bytes: &[u8]) -> HashMap<String, String> {
        assert!(bytes.len() >= 22, "ZIP too short");
        assert_eq!(&bytes[0..4], b"PK\x03\x04", "Missing ZIP local header signature");

        // Locate EOCD signature `PK\x05\x06`.
        let eocd_pos = bytes.len() - 22;
        assert_eq!(&bytes[eocd_pos..eocd_pos + 4], b"PK\x05\x06", "Missing ZIP EOCD");

        let mut files = HashMap::new();
        let mut pos = 0usize;
        while pos + 30 <= bytes.len() && &bytes[pos..pos + 4] == b"PK\x03\x04" {
            let expected_crc = u32::from_le_bytes(bytes[pos + 14..pos + 18].try_into().unwrap());
            let comp_size = u32::from_le_bytes(bytes[pos + 18..pos + 22].try_into().unwrap()) as usize;
            let uncomp_size = u32::from_le_bytes(bytes[pos + 22..pos + 26].try_into().unwrap()) as usize;
            assert_eq!(comp_size, uncomp_size);
            let name_len = u16::from_le_bytes(bytes[pos + 26..pos + 28].try_into().unwrap()) as usize;
            let extra_len = u16::from_le_bytes(bytes[pos + 28..pos + 30].try_into().unwrap()) as usize;
            let name_start = pos + 30;
            let data_start = name_start + name_len + extra_len;
            let name = String::from_utf8(bytes[name_start..name_start + name_len].to_vec()).unwrap();
            let payload = &bytes[data_start..data_start + comp_size];
            assert_eq!(crc32(payload), expected_crc, "CRC-32 mismatch for {name}");
            files.insert(name, String::from_utf8(payload.to_vec()).unwrap());
            pos = data_start + comp_size;
        }
        assert_eq!(&bytes[pos..pos + 4], b"PK\x01\x02", "Missing Central Directory");
        files
    }

    #[test]
    fn extract_table_and_export_valid_xlsx_with_merges_and_escaping() {
        let mk_word = |text: &str, x: f32, y: f32, w: f32, h: f32| OcrWord {
            text: text.into(),
            bounds: RectF::new(x, y, w, h),
            confidence: 1.0,
        };

        let ocr = OcrResult {
            language_tag: "en-US".into(),
            image_width: 600,
            image_height: 240,
            blocks: vec![OcrBlock {
                bounds: RectF::new(20.0, 10.0, 480.0, 180.0),
                lines: vec![
                    // Row 0: wide spanning title across all 3 columns
                    OcrLine {
                        text: "Q4 Sales & Metrics".into(),
                        bounds: RectF::new(30.0, 10.0, 440.0, 26.0),
                        words: vec![mk_word("Q4 Sales & Metrics", 30.0, 10.0, 440.0, 26.0)],
                        is_vertical: false,
                    },
                    // Row 1: 3 column headers
                    OcrLine {
                        text: "Product Region Revenue".into(),
                        bounds: RectF::new(20.0, 50.0, 460.0, 20.0),
                        words: vec![
                            mk_word("Product", 20.0, 50.0, 90.0, 20.0),
                            mk_word("Region", 200.0, 50.0, 80.0, 20.0),
                            mk_word("Revenue", 380.0, 50.0, 90.0, 20.0),
                        ],
                        is_vertical: false,
                    },
                    // Row 2: data row 1
                    OcrLine {
                        text: "SwiftPin APAC 12800".into(),
                        bounds: RectF::new(20.0, 90.0, 460.0, 20.0),
                        words: vec![
                            mk_word("SwiftPin", 20.0, 90.0, 90.0, 20.0),
                            mk_word("APAC", 200.0, 90.0, 60.0, 20.0),
                            mk_word("12800", 410.0, 90.0, 60.0, 20.0),
                        ],
                        is_vertical: false,
                    },
                    // Row 3: data row 2
                    OcrLine {
                        text: "Pro<Pack> EMEA 25600".into(),
                        bounds: RectF::new(20.0, 130.0, 460.0, 20.0),
                        words: vec![
                            mk_word("Pro<Pack>", 20.0, 130.0, 95.0, 20.0),
                            mk_word("EMEA", 200.0, 130.0, 60.0, 20.0),
                            mk_word("25600", 410.0, 130.0, 60.0, 20.0),
                        ],
                        is_vertical: false,
                    },
                ],
            }],
        };

        let table = extract_table_from_ocr(&ocr);
        assert_eq!(table.row_count(), 4);
        assert_eq!(table.col_count(), 3);
        assert!(table.first_row_is_header);
        assert_eq!(table.rows[0][0].col_span, 3);
        assert!(table.rows[0][1].covered);
        assert!(table.rows[0][2].covered);
        assert_eq!(table.rows[2][0].text, "SwiftPin");
        assert_eq!(table.rows[2][2].align, TableAlign::Right);

        let xlsx = export_table_xlsx_bytes(&table).expect("export xlsx");
        let files = parse_stored_zip(&xlsx);
        assert!(files.contains_key("[Content_Types].xml"));
        assert!(files.contains_key("_rels/.rels"));
        assert!(files.contains_key("xl/workbook.xml"));
        assert!(files.contains_key("xl/_rels/workbook.xml.rels"));
        assert!(files.contains_key("xl/styles.xml"));
        let sheet = files.get("xl/worksheets/sheet1.xml").unwrap();
        assert!(sheet.contains(r#"<mergeCell ref="A1:C1"/>"#), "sheet={sheet}");
        assert!(sheet.contains("Q4 Sales &amp; Metrics"), "sheet={sheet}");
        assert!(sheet.contains("Pro&lt;Pack&gt;"), "sheet={sheet}");
        assert!(sheet.contains("<v>12800</v>"), "sheet={sheet}");
    }

    #[test]
    fn extract_document_and_export_valid_docx_with_omml_lists_and_tables() {
        let mk_line = |text: &str, x: f32, y: f32, w: f32, h: f32| OcrLine {
            text: text.into(),
            bounds: RectF::new(x, y, w, h),
            words: vec![OcrWord {
                text: text.into(),
                bounds: RectF::new(x, y, w, h),
                confidence: 1.0,
            }],
            is_vertical: false,
        };

        let ocr = OcrResult {
            language_tag: "en-US".into(),
            image_width: 800,
            image_height: 600,
            blocks: vec![
                // H1 title (tall height 32px vs 16px body)
                OcrBlock {
                    bounds: RectF::new(20.0, 10.0, 400.0, 32.0),
                    lines: vec![mk_line("SwiftPin Architecture", 20.0, 10.0, 400.0, 32.0)],
                },
                // Body paragraph (16px)
                OcrBlock {
                    bounds: RectF::new(20.0, 60.0, 600.0, 40.0),
                    lines: vec![
                        mk_line("SwiftPin is an ultra-low-memory native screenshot", 20.0, 60.0, 520.0, 16.0),
                        mk_line("and OCR toolkit built in pure Rust.", 20.0, 82.0, 420.0, 16.0),
                    ],
                },
                // Bullet list
                OcrBlock {
                    bounds: RectF::new(30.0, 120.0, 400.0, 44.0),
                    lines: vec![
                        mk_line("• Offline WinRT OCR", 30.0, 120.0, 260.0, 16.0),
                        mk_line("• Pure-Rust Barcode Scanner", 30.0, 142.0, 300.0, 16.0),
                    ],
                },
                // Formula block
                OcrBlock {
                    bounds: RectF::new(40.0, 190.0, 220.0, 20.0),
                    lines: vec![mk_line(r"\frac{-b \pm \sqrt{b^2 - 4ac}}{2a}", 40.0, 190.0, 220.0, 20.0)],
                },
                // Inline 2x2 table
                OcrBlock {
                    bounds: RectF::new(20.0, 240.0, 400.0, 60.0),
                    lines: vec![
                        OcrLine {
                            text: "Metric Value".into(),
                            bounds: RectF::new(20.0, 240.0, 320.0, 16.0),
                            words: vec![
                                OcrWord { text: "Metric".into(), bounds: RectF::new(20.0, 240.0, 80.0, 16.0), confidence: 1.0 },
                                OcrWord { text: "Value".into(), bounds: RectF::new(240.0, 240.0, 80.0, 16.0), confidence: 1.0 },
                            ],
                            is_vertical: false,
                        },
                        OcrLine {
                            text: "IdleRAM 4MB".into(),
                            bounds: RectF::new(20.0, 268.0, 320.0, 16.0),
                            words: vec![
                                OcrWord { text: "IdleRAM".into(), bounds: RectF::new(20.0, 268.0, 80.0, 16.0), confidence: 1.0 },
                                OcrWord { text: "4MB".into(), bounds: RectF::new(240.0, 268.0, 60.0, 16.0), confidence: 1.0 },
                            ],
                            is_vertical: false,
                        },
                    ],
                },
            ],
        };

        let doc = extract_document_from_ocr(&ocr);
        assert_eq!(doc.title.as_deref(), Some("SwiftPin Architecture"));
        assert!(doc.blocks.iter().any(|b| matches!(b, DocumentBlock::Heading { level: 1, .. })));
        assert!(doc.blocks.iter().any(|b| matches!(b, DocumentBlock::Paragraph(_))));
        assert!(doc.blocks.iter().any(|b| matches!(b, DocumentBlock::List { ordered: false, .. })));
        assert!(doc.blocks.iter().any(|b| matches!(b, DocumentBlock::Formula(_))));
        assert!(doc.blocks.iter().any(|b| matches!(b, DocumentBlock::Table(_))));

        let md = doc.to_markdown();
        assert!(md.contains("# SwiftPin Architecture"));
        assert!(md.contains("- Offline WinRT OCR"));
        assert!(md.contains("$$"));

        let docx = export_document_docx_bytes(&doc).expect("export docx");
        let files = parse_stored_zip(&docx);
        assert!(files.contains_key("[Content_Types].xml"));
        assert!(files.contains_key("word/styles.xml"));
        assert!(files.contains_key("word/numbering.xml"));
        let word_xml = files.get("word/document.xml").unwrap();
        assert!(word_xml.contains(r#"<w:pStyle w:val="Heading1"/>"#));
        assert!(word_xml.contains("<w:numId w:val=\"1\"/>"));
        assert!(word_xml.contains("<m:oMathPara><m:oMath>"));
        assert!(word_xml.contains("<m:f><m:num>"));
        assert!(word_xml.contains("<w:tbl>"));

        // Also verify standalone `export_formula_docx_bytes`.
        let formula_docx = crate::formula::export_formula_docx_bytes(&[FormulaItem {
            id: 1,
            latex: r"E = mc^2".into(),
            bounds: RectF::default(),
            confidence: 1.0,
        }])
        .expect("formula docx");
        let f_files = parse_stored_zip(&formula_docx);
        assert!(f_files.get("word/document.xml").unwrap().contains("<m:sSup>"));
    }

    #[test]
    fn stored_png_encoder_produces_valid_signature_and_chunks() {
        let frame = RgbaFrame::new_solid(16, 12, core_types::RgbaColor::BRAND_BLUE);
        let png = encode_rgba_stored_png(&frame).expect("encode png");
        assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[12..16], b"IHDR");
        assert!(png.windows(4).any(|w| w == b"IDAT"));
        assert!(png.ends_with(&[0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82]));
    }
}
