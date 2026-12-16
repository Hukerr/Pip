//! Native Win32 Clipboard I/O (`PNG`, `CF_DIBV5`, `CF_DIB`, `CF_HDROP`, `CF_UNICODETEXT`, `HTML Format`),
//! Smart Clipboard-to-Pin Classifier (Image / Dynamic / Color / Formula / Files / HTML / PlainText),
//! HiDPI Copy Downscale, Copy-Image-As-File modes, and optional `SendInput` Auto-Paste (`Ctrl+V`).

use core_types::config::{ClipboardImageFileMode, PinSettings};
use core_types::{
    parse_color_text, BgraFrame, DynamicImageFormat, ExportFormat, ExportOptions, RgbaColor,
    RgbaFrame,
};
use fast_image_resize::images::Image as FirImage;
use fast_image_resize::{PixelType, ResizeAlg, ResizeOptions, Resizer};
use pin_manager::{detect_dynamic_format, is_probable_latex};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;
use windows::core::w;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, RPC_E_CHANGED_MODE};
use windows::Win32::Graphics::Gdi::{BITMAPINFOHEADER, BITMAPV5HEADER, BI_BITFIELDS, BI_RGB};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardOwner, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetActiveWindow, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VK_CONTROL,
    VIRTUAL_KEY,
};
use windows::Win32::UI::Shell::DROPFILES;

const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const CF_DIBV5: u32 = 17;

/// Classified clipboard content ready to spawn any of PixPin's clipboard-triggered Pin types.
#[derive(Debug, Clone)]
pub enum ClipboardPinPayload {
    Image(BgraFrame),
    Dynamic {
        path: PathBuf,
        format: DynamicImageFormat,
    },
    Color {
        raw_text: String,
        color: RgbaColor,
    },
    Formula {
        latex: String,
    },
    Files(Vec<PathBuf>),
    Text {
        plain: String,
        html: Option<String>,
    },
}

struct ClipboardGuard;

impl ClipboardGuard {
    fn open(owner: Option<HWND>) -> Result<Self, String> {
        for _ in 0..8 {
            if unsafe { OpenClipboard(owner).is_ok() } {
                return Ok(Self);
            }
            thread::sleep(Duration::from_millis(12));
        }
        Err("打开剪贴板超时（剪贴板可能正被其他程序占用）".into())
    }
}

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

fn png_clipboard_format() -> u32 {
    unsafe { RegisterClipboardFormatW(w!("PNG")) }
}

fn html_clipboard_format() -> u32 {
    unsafe { RegisterClipboardFormatW(w!("HTML Format")) }
}

/// Build the payload before opening the clipboard. Ownership transfers to
/// Windows only after SetClipboardData succeeds.
struct ClipboardBlock {
    memory: HGLOBAL,
}

impl ClipboardBlock {
    fn from_bytes(data: &[u8]) -> Result<Self, String> {
        Self::prepare(data.len(), |out| out.copy_from_slice(data))
    }

    fn prepare(size: usize, fill: impl FnOnce(&mut [u8])) -> Result<Self, String> {
        let hmem = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, size) }
            .map_err(|e| format!("分配剪贴板内存失败: {e}"))?;
        let block = Self { memory: hmem };
        let ptr = unsafe { GlobalLock(hmem) };
        if ptr.is_null() {
            return Err("锁定剪贴板内存失败".into());
        }
        // GlobalLock returns the zero-initialized block, exclusively owned until publish.
        fill(unsafe { std::slice::from_raw_parts_mut(ptr.cast::<u8>(), size) });
        unsafe {
            let _ = GlobalUnlock(hmem);
        }
        Ok(block)
    }

    fn publish(self, format: u32) -> Result<(), String> {
        unsafe { SetClipboardData(format, Some(HANDLE(self.memory.0))) }
            .map_err(|e| format!("写入剪贴板数据失败 (格式 {format}): {e}"))?;
        std::mem::forget(self);
        Ok(())
    }
}

impl Drop for ClipboardBlock {
    fn drop(&mut self) {
        unsafe {
            let _ = GlobalFree(Some(self.memory));
        }
    }
}

fn put_global_bytes(format: u32, data: &[u8]) -> Result<(), String> {
    ClipboardBlock::from_bytes(data)?.publish(format)
}

fn read_global_bytes(format: u32) -> Option<Vec<u8>> {
    unsafe {
        let handle = GetClipboardData(format).ok()?;
        let hmem = HGLOBAL(handle.0);
        let size = GlobalSize(hmem);
        if size == 0 {
            return None;
        }
        let ptr = GlobalLock(hmem);
        if ptr.is_null() {
            return None;
        }
        let slice = std::slice::from_raw_parts(ptr as *const u8, size);
        let out = slice.to_vec();
        let _ = GlobalUnlock(hmem);
        Some(out)
    }
}

/// Apply optional HiDPI copy downscaling (e.g., 200% DPI screen downscaled to 100% -> 0.5x).
pub fn downscale_for_hdpi_copy(
    frame: &RgbaFrame,
    source_dpi_scale: f32,
    target_percent: Option<u16>,
) -> RgbaFrame {
    let Some(target_pct) = target_percent else {
        return frame.clone();
    };
    let target_scale = (target_pct as f32) / 100.0;
    if source_dpi_scale <= target_scale + 0.01 || frame.width < 2 || frame.height < 2 {
        return frame.clone();
    }
    let ratio = target_scale / source_dpi_scale;
    let dst_w = ((frame.width as f32 * ratio).round() as u32).max(1);
    let dst_h = ((frame.height as f32 * ratio).round() as u32).max(1);

    // Pack tightly in case stride > width * 4
    let mut src_packed = Vec::with_capacity((frame.width * frame.height * 4) as usize);
    for y in 0..frame.height as usize {
        let off = y * frame.stride as usize;
        src_packed.extend_from_slice(&frame.data[off..off + (frame.width as usize) * 4]);
    }
    let Ok(src_img) = FirImage::from_vec_u8(frame.width, frame.height, src_packed, PixelType::U8x4)
    else {
        return frame.clone();
    };
    let mut dst_img = FirImage::new(dst_w, dst_h, PixelType::U8x4);
    let mut resizer = Resizer::new();
    let opts = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(
        fast_image_resize::FilterType::Lanczos3,
    ));
    if resizer.resize(&src_img, &mut dst_img, Some(&opts)).is_err() {
        return frame.clone();
    }
    RgbaFrame::from_vec(dst_w, dst_h, dst_w * 4, dst_img.into_vec()).unwrap_or_else(|| frame.clone())
}

/// Fast PNG encoder (`Compression::Fast` + `FilterType::Sub`) — 8×–12× faster than default PNG
/// compression while producing 100% standard lossless RGBA PNG bytes.
pub fn encode_png_bytes_fast(frame: &RgbaFrame) -> Result<Vec<u8>, String> {
    if frame.width == 0 || frame.height == 0 {
        return Err("图像尺寸为空".into());
    }
    let mut out = Vec::with_capacity(((frame.width * frame.height) as usize).min(2 * 1024 * 1024));
    {
        let mut encoder = png::Encoder::new(&mut out, frame.width, frame.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        encoder.set_filter(png::Filter::Sub);
        let mut writer = encoder
            .write_header()
            .map_err(|e| format!("PNG 头写入失败: {e}"))?;
        let row_bytes = (frame.width as usize) * 4;
        if frame.stride as usize == row_bytes && frame.data.len() >= row_bytes * frame.height as usize
        {
            writer
                .write_image_data(&frame.data[..row_bytes * frame.height as usize])
                .map_err(|e| format!("PNG 编码失败: {e}"))?;
        } else {
            let mut packed = Vec::with_capacity(row_bytes * frame.height as usize);
            for y in 0..frame.height as usize {
                let off = y * frame.stride as usize;
                packed.extend_from_slice(&frame.data[off..off + row_bytes]);
            }
            writer
                .write_image_data(&packed)
                .map_err(|e| format!("PNG 编码失败: {e}"))?;
        }
    }
    Ok(out)
}

/// Some chat clients use CF_DIB directly and cannot consume the top-down,
/// bitfield bitmap Windows synthesizes from CF_DIBV5. Supply a classic
/// bottom-up BGR bitmap as well, without a BMP file header.
fn write_compat_dib(frame: &BgraFrame, out: &mut [u8]) {
    let width = frame.width as usize;
    let height = frame.height as usize;
    let header_len = std::mem::size_of::<BITMAPINFOHEADER>();
    let (header, pixels) = out.split_at_mut(header_len);
    header.fill(0);
    header[0..4].copy_from_slice(&(header_len as u32).to_le_bytes());
    header[4..8].copy_from_slice(&(width as i32).to_le_bytes());
    header[8..12].copy_from_slice(&(height as i32).to_le_bytes());
    header[12..14].copy_from_slice(&1u16.to_le_bytes());
    header[14..16].copy_from_slice(&24u16.to_le_bytes());
    header[16..20].copy_from_slice(&BI_RGB.0.to_le_bytes());
    header[20..24].copy_from_slice(&(pixels.len() as u32).to_le_bytes());

    let row_bytes = width * 3;
    let stride = row_bytes.next_multiple_of(4);
    let rows = frame.data.chunks_exact(frame.stride as usize).take(height);
    for (src, dst) in rows.zip(pixels.chunks_exact_mut(stride).rev()) {
        let (colors, padding) = dst.split_at_mut(row_bytes);
        padding.fill(0);
        for (pixel, bgr) in src.chunks_exact(4).zip(colors.chunks_exact_mut(3)) {
            let alpha = u16::from(pixel[3]);
            if alpha == 255 {
                bgr.copy_from_slice(&pixel[..3]);
            } else {
                // Flatten the fallback onto white so transparent pixels outside
                // a rounded or freehand selection cannot reveal the desktop.
                for (out, &component) in bgr.iter_mut().zip(pixel) {
                    *out = ((u16::from(component) * alpha + 255 * (255 - alpha) + 127) / 255) as u8;
                }
            }
        }
    }
}

fn publish_image(
    owner: Option<HWND>,
    frame: &BgraFrame,
    png: Option<&[u8]>,
    file: Option<PathBuf>,
) -> Result<u32, String> {
    let width = frame.width as usize;
    let height = frame.height as usize;
    if width == 0 || height == 0 {
        return Err("图像尺寸为空".into());
    }
    let buffer_size = (frame.stride as usize).checked_mul(height);
    if frame.width.checked_mul(4).is_none_or(|row| row > frame.stride)
        || buffer_size.is_none_or(|size| size > frame.data.len())
        || width * 4 * height > u32::MAX as usize
    {
        return Err("图像尺寸或行跨度无效".into());
    }
    let dib_len = std::mem::size_of::<BITMAPINFOHEADER>() + (width * 3).next_multiple_of(4) * height;
    let v5_len = std::mem::size_of::<BITMAPV5HEADER>() + width * 4 * height;
    let compat = ClipboardBlock::prepare(dib_len, |out| write_compat_dib(frame, out))?;
    let original = ClipboardBlock::prepare(v5_len, |out| write_dibv5(frame, out))?;
    let png = png.map(ClipboardBlock::from_bytes).transpose()?;
    let guard = ClipboardGuard::open(owner)?;
    unsafe {
        EmptyClipboard().map_err(|e| format!("清空剪贴板失败: {e}"))?;
    }
    if let Some(png) = png {
        png.publish(png_clipboard_format())?;
    }
    original.publish(CF_DIBV5)?;
    compat.publish(CF_DIB)?;
    if let Some(path) = file {
        let _ = put_global_bytes(CF_HDROP, &build_hdrop_bytes(&[path]));
    }
    // Windows adds synthesized formats (e.g. CF_BITMAP) on CloseClipboard.
    // Reading the sequence before close invalidates our own background PNG job.
    drop(guard);
    Ok(unsafe { GetClipboardSequenceNumber() })
}

/// Publish both native bitmap formats before returning to the caller.
pub fn write_dibv5_to_clipboard_fast(
    frame: &RgbaFrame,
    hdpi_downscale_percent: Option<u16>,
    owner: Option<HWND>,
) -> Result<(RgbaFrame, u32), String> {
    let effective = downscale_for_hdpi_copy(frame, frame.dpi_scale, hdpi_downscale_percent);
    let seq = publish_image(owner, &effective.to_bgra(), None, None)?;
    Ok((effective, seq))
}

/// Plain screenshots can supply both bitmaps directly from their BGRA pixels.
pub fn write_bgra_dibv5_to_clipboard_fast(
    frame: &BgraFrame,
    owner: Option<HWND>,
) -> Result<u32, String> {
    publish_image(owner, frame, None, None)
}

/// Append PNG and an optional file only while our original bitmaps are current.
pub fn append_clipboard_png_and_hdrop_if_current(
    expected_seq: u32,
    owner: Option<HWND>,
    png_bytes: &[u8],
    optional_hdrop_path: Option<PathBuf>,
) -> bool {
    if expected_seq == 0 || unsafe { GetClipboardSequenceNumber() } != expected_seq {
        return false;
    }
    let Ok(png) = ClipboardBlock::from_bytes(png_bytes) else {
        return false;
    };
    let Ok(_guard) = ClipboardGuard::open(owner) else {
        return false;
    };
    // Another app can copy between our CloseClipboard and the sequence read.
    if unsafe { GetClipboardSequenceNumber() } != expected_seq
        || unsafe { GetClipboardOwner().ok() } != owner
    {
        return false;
    }
    if png.publish(png_clipboard_format()).is_err() {
        return false;
    }
    if let Some(p) = optional_hdrop_path {
        let hdrop = build_hdrop_bytes(&[p]);
        return put_global_bytes(CF_HDROP, &hdrop).is_ok();
    }
    true
}

/// Resolve and write the optional `CF_HDROP` temp image file for `file_mode`, reusing
/// `preencoded_png` whenever the target format is PNG (eliminates duplicate PNG encoding!).
pub fn write_temp_clipboard_file_for_mode(
    frame: &RgbaFrame,
    preencoded_png: Option<&[u8]>,
    file_mode: ClipboardImageFileMode,
    temp_dir: &Path,
) -> Option<PathBuf> {
    let has_alpha = frame.data.chunks_exact(4).any(|px| px[3] < 255);
    match file_mode {
        ClipboardImageFileMode::Disabled => None,
        ClipboardImageFileMode::Auto if !has_alpha => None,
        ClipboardImageFileMode::Auto | ClipboardImageFileMode::Png => {
            if let Some(png_bytes) = preencoded_png {
                write_temp_clipboard_png_bytes(png_bytes, temp_dir).ok()
            } else {
                write_temp_clipboard_file(frame, ExportFormat::Png, temp_dir).ok()
            }
        }
        ClipboardImageFileMode::Jpg => {
            write_temp_clipboard_file(frame, ExportFormat::Jpg, temp_dir).ok()
        }
        ClipboardImageFileMode::Webp => {
            write_temp_clipboard_file(frame, ExportFormat::Webp, temp_dir).ok()
        }
        ClipboardImageFileMode::Bmp => {
            write_temp_clipboard_file(frame, ExportFormat::Bmp, temp_dir).ok()
        }
        ClipboardImageFileMode::Avif => {
            write_temp_clipboard_file(frame, ExportFormat::Avif, temp_dir).ok()
        }
    }
}

fn write_temp_clipboard_png_bytes(png_bytes: &[u8], temp_dir: &Path) -> Result<PathBuf, String> {
    let _ = std::fs::create_dir_all(temp_dir);
    let filename = format!("swiftpin_clip_{}.png", uuid::Uuid::now_v7());
    let path = temp_dir.join(filename);
    std::fs::write(&path, png_bytes)
        .map_err(|e| format!("写入剪贴板临时 PNG 文件失败: {e}"))?;
    Ok(path)
}

/// Copy a rendered image with PNG, both native bitmaps and an optional file.
pub fn write_image_to_clipboard(
    frame: &RgbaFrame,
    file_mode: ClipboardImageFileMode,
    hdpi_downscale_percent: Option<u16>,
    temp_dir: &Path,
) -> Result<(), String> {
    let active = unsafe { GetActiveWindow() };
    write_image_to_clipboard_with_owner(
        (!active.is_invalid()).then_some(active),
        frame,
        file_mode,
        hdpi_downscale_percent,
        temp_dir,
    )
}

/// A pin can be copied without activating its window. Use the shell HWND in that case.
pub fn write_image_to_clipboard_with_owner(
    owner: Option<HWND>,
    frame: &RgbaFrame,
    file_mode: ClipboardImageFileMode,
    hdpi_downscale_percent: Option<u16>,
    temp_dir: &Path,
) -> Result<(), String> {
    let effective = downscale_for_hdpi_copy(frame, frame.dpi_scale, hdpi_downscale_percent);
    let png_bytes = encode_png_bytes_fast(&effective)?;
    let optional_hdrop_path =
        write_temp_clipboard_file_for_mode(&effective, Some(&png_bytes), file_mode, temp_dir);
    publish_image(owner, &effective.to_bgra(), Some(&png_bytes), optional_hdrop_path)?;
    Ok(())
}

fn write_temp_clipboard_file(
    frame: &RgbaFrame,
    format: ExportFormat,
    temp_dir: &Path,
) -> Result<PathBuf, String> {
    let _ = std::fs::create_dir_all(temp_dir);
    let filename = format!("swiftpin_clip_{}.{}", uuid::Uuid::now_v7(), format.extension());
    let path = temp_dir.join(filename);
    let opts = ExportOptions {
        format,
        quality: 95,
        ..ExportOptions::default()
    };
    render_canvas::export_image_to_file(&path, frame, None, &opts)
        .map_err(|e| format!("写入剪贴板临时图像文件失败: {e}"))?;
    Ok(path)
}

/// Write UTF-16 text (and optional CF_HTML payload) to the Windows clipboard.
pub fn write_text_to_clipboard(plain: &str, html: Option<&str>) -> Result<(), String> {
    let mut wide: Vec<u16> = plain.encode_utf16().collect();
    wide.push(0);
    let bytes: Vec<u8> = wide.iter().flat_map(|u| u.to_le_bytes()).collect();

    let _guard = ClipboardGuard::open(None)?;
    unsafe {
        EmptyClipboard().map_err(|e| format!("清空剪贴板失败: {e}"))?;
    }
    put_global_bytes(CF_UNICODETEXT, &bytes)?;
    if let Some(h) = html {
        let cf_html = format_cf_html(h);
        let _ = put_global_bytes(html_clipboard_format(), cf_html.as_bytes());
    }
    Ok(())
}

/// Write a list of file paths (`CF_HDROP`) to the Windows clipboard.
pub fn write_files_to_clipboard(paths: &[PathBuf]) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    let hdrop = build_hdrop_bytes(paths);
    let _guard = ClipboardGuard::open(None)?;
    unsafe {
        EmptyClipboard().map_err(|e| format!("清空剪贴板失败: {e}"))?;
    }
    put_global_bytes(CF_HDROP, &hdrop)
}

/// Read Unicode text from the clipboard if available.
pub fn read_clipboard_text() -> Option<String> {
    let _guard = ClipboardGuard::open(None).ok()?;
    let bytes = read_global_bytes(CF_UNICODETEXT)?;
    decode_utf16_nul(&bytes)
}

/// Read `CF_HDROP` file paths from the clipboard if available.
pub fn read_clipboard_files() -> Option<Vec<PathBuf>> {
    let _guard = ClipboardGuard::open(None).ok()?;
    if unsafe { IsClipboardFormatAvailable(CF_HDROP).is_err() } {
        return None;
    }
    let bytes = read_global_bytes(CF_HDROP)?;
    let paths = parse_hdrop_bytes(&bytes);
    (!paths.is_empty()).then_some(paths)
}

/// Lightweight clipboard backup/restore used by `PinSelectedExplorerFiles` so we can
/// temporarily send `Ctrl+C` to Windows Explorer without losing the user's clipboard.
#[derive(Debug, Clone, Default)]
pub struct ClipboardSnapshot {
    text: Option<String>,
    html: Option<String>,
    files: Option<Vec<PathBuf>>,
    png: Option<Vec<u8>>,
    dibv5: Option<Vec<u8>>,
    dib: Option<Vec<u8>>,
}

impl ClipboardSnapshot {
    pub fn capture() -> Self {
        let Ok(_guard) = ClipboardGuard::open(None) else {
            return Self::default();
        };
        let files = if unsafe { IsClipboardFormatAvailable(CF_HDROP).is_ok() } {
            read_global_bytes(CF_HDROP)
                .map(|b| parse_hdrop_bytes(&b))
                .filter(|v| !v.is_empty())
        } else {
            None
        };
        let png_fmt = png_clipboard_format();
        let png = if unsafe { IsClipboardFormatAvailable(png_fmt).is_ok() } {
            read_global_bytes(png_fmt)
        } else {
            None
        };
        let dibv5 = if unsafe { IsClipboardFormatAvailable(CF_DIBV5).is_ok() } {
            read_global_bytes(CF_DIBV5)
        } else {
            None
        };
        let dib = if unsafe { IsClipboardFormatAvailable(CF_DIB).is_ok() } {
            read_global_bytes(CF_DIB)
        } else {
            None
        };
        let text = if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT).is_ok() } {
            read_global_bytes(CF_UNICODETEXT).and_then(|b| decode_utf16_nul(&b))
        } else {
            None
        };
        let html_fmt = html_clipboard_format();
        let html = if unsafe { IsClipboardFormatAvailable(html_fmt).is_ok() } {
            read_global_bytes(html_fmt).and_then(|b| String::from_utf8(b).ok())
        } else {
            None
        };
        Self {
            text,
            html,
            files,
            png,
            dibv5,
            dib,
        }
    }

    pub fn restore(&self) {
        let Ok(_guard) = ClipboardGuard::open(None) else {
            return;
        };
        unsafe {
            let _ = EmptyClipboard();
        }
        if let Some(ref files) = self.files {
            let hdrop = build_hdrop_bytes(files);
            let _ = put_global_bytes(CF_HDROP, &hdrop);
        }
        if let Some(ref png) = self.png {
            let _ = put_global_bytes(png_clipboard_format(), png);
        }
        if let Some(ref dib) = self.dibv5 {
            let _ = put_global_bytes(CF_DIBV5, dib);
        }
        if let Some(ref dib) = self.dib {
            let _ = put_global_bytes(CF_DIB, dib);
        }
        if let Some(ref txt) = self.text {
            let mut wide: Vec<u16> = txt.encode_utf16().collect();
            wide.push(0);
            let bytes: Vec<u8> = wide.iter().flat_map(|u| u.to_le_bytes()).collect();
            let _ = put_global_bytes(CF_UNICODETEXT, &bytes);
        }
        if let Some(ref html) = self.html {
            let _ = put_global_bytes(html_clipboard_format(), html.as_bytes());
        }
    }
}

/// Synthesize a clean `Ctrl+C` keystroke (used for reading selected Windows Explorer files).
pub fn send_ctrl_c_copy() {
    let make_key = |vk: VIRTUAL_KEY, up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { Default::default() },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let inputs = [
        make_key(VK_CONTROL, false),
        make_key(VIRTUAL_KEY(b'C' as u16), false),
        make_key(VIRTUAL_KEY(b'C' as u16), true),
        make_key(VK_CONTROL, true),
    ];
    unsafe {
        let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

/// Check if a file path has an image extension eligible for single-file image pinning.
fn is_image_file_candidate(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "jfif" | "bmp" | "dib" | "webp" | "gif" | "apng" | "tif" | "tiff" | "ico" | "avif"
    )
}

/// Read and classify clipboard content into the matching PixPin Pin payload (`Ctrl+2`).
pub fn read_clipboard_pin_payload(settings: &PinSettings) -> Option<ClipboardPinPayload> {
    let _guard = ClipboardGuard::open(None).ok()?;

    // 1. Files (`CF_HDROP`)
    if unsafe { IsClipboardFormatAvailable(CF_HDROP).is_ok() } {
        if let Some(bytes) = read_global_bytes(CF_HDROP) {
            let paths = parse_hdrop_bytes(&bytes);
            if !paths.is_empty() {
                if let Some(classified) = classify_file_list(&paths, settings) {
                    return Some(classified);
                }
            }
        }
    }

    // 2. Direct PNG or DIBV5/DIB image
    if settings.enable_image_pin {
        let png_fmt = png_clipboard_format();
        if unsafe { IsClipboardFormatAvailable(png_fmt).is_ok() } {
            if let Some(png_bytes) = read_global_bytes(png_fmt) {
                if let Some(frame) = decode_png_to_bgra(&png_bytes) {
                    return Some(ClipboardPinPayload::Image(frame));
                }
            }
        }
        if unsafe { IsClipboardFormatAvailable(CF_DIBV5).is_ok() } {
            if let Some(dib_bytes) = read_global_bytes(CF_DIBV5) {
                if let Some(frame) = decode_dib_to_bgra(&dib_bytes) {
                    return Some(ClipboardPinPayload::Image(frame));
                }
            }
        }
        if unsafe { IsClipboardFormatAvailable(CF_DIB).is_ok() } {
            if let Some(dib_bytes) = read_global_bytes(CF_DIB) {
                if let Some(frame) = decode_dib_to_bgra(&dib_bytes) {
                    return Some(ClipboardPinPayload::Image(frame));
                }
            }
        }
    }

    // 3. Text -> Color / Formula / Rich HTML / Plain Text
    if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT).is_ok() } {
        if let Some(raw_bytes) = read_global_bytes(CF_UNICODETEXT) {
            if let Some(plain) = decode_utf16_nul(&raw_bytes) {
                let html = if unsafe { IsClipboardFormatAvailable(html_clipboard_format()).is_ok() }
                {
                    read_global_bytes(html_clipboard_format())
                        .and_then(|b| String::from_utf8(b).ok())
                        .map(|s| extract_cf_html_fragment(&s))
                } else {
                    None
                };
                return classify_text_payload(&plain, html, settings);
            }
        }
    }
    None
}

/// Pure classifier for text clipboard payloads (Color -> Formula -> Text/HTML).
pub fn classify_text_payload(
    plain: &str,
    html: Option<String>,
    settings: &PinSettings,
) -> Option<ClipboardPinPayload> {
    let trimmed = plain.trim();
    if trimmed.is_empty() {
        return None;
    }
    if settings.enable_color_pin {
        if let Some(color) = parse_color_text(trimmed) {
            return Some(ClipboardPinPayload::Color {
                raw_text: trimmed.to_string(),
                color,
            });
        }
    }
    if settings.enable_formula_pin && is_probable_latex(trimmed) {
        return Some(ClipboardPinPayload::Formula {
            latex: trimmed.to_string(),
        });
    }
    if settings.enable_text_pin {
        return Some(ClipboardPinPayload::Text {
            plain: plain.to_string(),
            html,
        });
    }
    None
}

/// Pure classifier for dropped or copied file lists.
pub fn classify_file_list(
    paths: &[PathBuf],
    settings: &PinSettings,
) -> Option<ClipboardPinPayload> {
    if paths.is_empty() {
        return None;
    }
    if paths.len() == 1 {
        let p = &paths[0];
        let meta_ok = std::fs::metadata(p)
            .ok()
            .is_some_and(|m| m.is_file() && m.len() <= 64 * 1024 * 1024);
        if meta_ok && is_image_file_candidate(p) {
            if let Ok(bytes) = std::fs::read(p) {
                if let Some(dyn_fmt) = detect_dynamic_format(&bytes, Some(p)) {
                    return Some(ClipboardPinPayload::Dynamic {
                        path: p.clone(),
                        format: dyn_fmt,
                    });
                }
                if settings.enable_image_pin {
                    if let Some(frame) = decode_image_bytes_to_bgra(&bytes) {
                        return Some(ClipboardPinPayload::Image(frame));
                    }
                }
            }
        }
    }
    if settings.enable_file_pin {
        Some(ClipboardPinPayload::Files(paths.to_vec()))
    } else {
        None
    }
}

/// Synthesize a clean `Ctrl+V` keystroke into the active window when `auto_paste_after_copy` is enabled.
pub fn send_ctrl_v_paste() {
    let make_key = |vk: VIRTUAL_KEY, up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { Default::default() },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let inputs = [
        make_key(VK_CONTROL, false),
        make_key(VIRTUAL_KEY(b'V' as u16), false),
        make_key(VIRTUAL_KEY(b'V' as u16), true),
        make_key(VK_CONTROL, true),
    ];
    unsafe {
        let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

pub fn encode_cf_dibv5_from_bgra(frame: &BgraFrame) -> Vec<u8> {
    let size = std::mem::size_of::<BITMAPV5HEADER>() + frame.width as usize * 4 * frame.height as usize;
    let mut out = vec![0u8; size];
    write_dibv5(frame, &mut out);
    out
}

fn write_dibv5(frame: &BgraFrame, out: &mut [u8]) {
    let hdr_size = std::mem::size_of::<BITMAPV5HEADER>();
    let row_bytes = (frame.width as usize) * 4;
    let hdr = BITMAPV5HEADER {
        bV5Size: hdr_size as u32,
        bV5Width: frame.width as i32,
        bV5Height: -(frame.height as i32), // top-down
        bV5Planes: 1,
        bV5BitCount: 32,
        bV5Compression: BI_BITFIELDS,
        bV5SizeImage: frame.width * frame.height * 4,
        bV5RedMask: 0x00FF_0000,
        bV5GreenMask: 0x0000_FF00,
        bV5BlueMask: 0x0000_00FF,
        bV5AlphaMask: 0xFF00_0000,
        bV5CSType: 0x7352_4742, // LCS_sRGB
        ..Default::default()
    };
    unsafe {
        std::ptr::copy_nonoverlapping(
            (&hdr as *const BITMAPV5HEADER) as *const u8,
            out.as_mut_ptr(),
            hdr_size,
        );
    }
    if frame.stride as usize == row_bytes && frame.data.len() >= row_bytes * frame.height as usize {
        out[hdr_size..].copy_from_slice(&frame.data[..row_bytes * frame.height as usize]);
    } else {
        for y in 0..frame.height as usize {
            let s_off = y * frame.stride as usize;
            let d_off = hdr_size + y * row_bytes;
            out[d_off..d_off + row_bytes].copy_from_slice(&frame.data[s_off..s_off + row_bytes]);
        }
    }
}

fn decode_dib_to_bgra(bytes: &[u8]) -> Option<BgraFrame> {
    if bytes.len() < 40 {
        return None;
    }
    let hdr_size = u32::from_le_bytes(bytes[0..4].try_into().ok()?) as usize;
    let width = i32::from_le_bytes(bytes[4..8].try_into().ok()?);
    let height_raw = i32::from_le_bytes(bytes[8..12].try_into().ok()?);
    let bpp = u16::from_le_bytes(bytes[14..16].try_into().ok()?);
    let comp = u32::from_le_bytes(bytes[16..20].try_into().ok()?);
    if width <= 0 || height_raw == 0 || (bpp != 24 && bpp != 32) {
        return None;
    }
    let top_down = height_raw < 0;
    let w = width as u32;
    let h = height_raw.unsigned_abs();
    let mut pixel_offset = hdr_size;
    if comp == BI_BITFIELDS.0 && hdr_size == 40 {
        pixel_offset += 12;
    }
    let src_stride = (((w as usize * bpp as usize) + 31) / 32) * 4;
    if pixel_offset + src_stride * h as usize > bytes.len() {
        return None;
    }
    let mut bgra = vec![0u8; (w * h * 4) as usize];
    for y in 0..h as usize {
        let sy = if top_down { y } else { (h as usize - 1) - y };
        let srow = &bytes[pixel_offset + sy * src_stride..pixel_offset + (sy + 1) * src_stride];
        let drow = &mut bgra[y * (w as usize) * 4..(y + 1) * (w as usize) * 4];
        if bpp == 32 {
            drow.copy_from_slice(&srow[..(w as usize) * 4]);
            if comp == BI_RGB.0 && drow.chunks_exact(4).all(|p| p[3] == 0) {
                for p in drow.chunks_exact_mut(4) {
                    p[3] = 255;
                }
            }
        } else {
            for x in 0..w as usize {
                drow[x * 4] = srow[x * 3];
                drow[x * 4 + 1] = srow[x * 3 + 1];
                drow[x * 4 + 2] = srow[x * 3 + 2];
                drow[x * 4 + 3] = 255;
            }
        }
    }
    BgraFrame::from_vec(w, h, w * 4, bgra)
}

/// Decode PNG, JPEG, BMP, WebP, TIFF, GIF (frame 0), ICO, or AVIF bytes into a `BgraFrame`.
/// Uses pure-Rust PNG decoding first, then falls back to Windows WIC (`IWICImagingFactory`)
/// so zero heavy codecs are needed and `.jpg`/`.bmp`/`.webp`/`.tiff` files pin as real images!
pub fn decode_image_bytes_to_bgra(bytes: &[u8]) -> Option<BgraFrame> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        if let Some(frame) = decode_png_to_bgra(bytes) {
            return Some(frame);
        }
    }
    decode_via_wic_to_bgra(bytes)
}

/// Decode any supported image bytes into an `RgbaFrame`.
pub fn decode_image_bytes_to_rgba(bytes: &[u8]) -> Option<RgbaFrame> {
    decode_image_bytes_to_bgra(bytes).map(|b| b.to_rgba())
}

/// Decode any supported image file (`.png`, `.jpg`, `.jpeg`, `.bmp`, `.webp`, `.tiff`, `.gif`)
/// from disk into an `RgbaFrame`.
pub fn decode_image_file_to_rgba(path: &Path) -> Option<RgbaFrame> {
    let bytes = std::fs::read(path).ok()?;
    decode_image_bytes_to_rgba(&bytes)
}

fn decode_via_wic_to_bgra(bytes: &[u8]) -> Option<BgraFrame> {
    if bytes.is_empty() {
        return None;
    }
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let should_uninit = hr.is_ok();
        if hr.is_err() && hr != RPC_E_CHANGED_MODE {
            return None;
        }
        let result = (|| -> Option<BgraFrame> {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
            let stream = factory.CreateStream().ok()?;
            stream.InitializeFromMemory(bytes).ok()?;
            let decoder = factory
                .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
                .ok()?;
            let frame = decoder.GetFrame(0).ok()?;
            let converter = factory.CreateFormatConverter().ok()?;
            converter
                .Initialize(
                    &frame,
                    &GUID_WICPixelFormat32bppBGRA,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .ok()?;
            let mut w = 0u32;
            let mut h = 0u32;
            converter.GetSize(&mut w, &mut h).ok()?;
            if w == 0 || h == 0 || w > 32_768 || h > 32_768 {
                return None;
            }
            let stride = w.checked_mul(4)?;
            let total = (stride as usize).checked_mul(h as usize)?;
            let mut bgra = vec![0u8; total];
            converter
                .CopyPixels(std::ptr::null(), stride, &mut bgra)
                .ok()?;
            BgraFrame::from_vec(w, h, stride, bgra)
        })();
        if should_uninit {
            CoUninitialize();
        }
        result
    }
}

fn decode_png_to_bgra(bytes: &[u8]) -> Option<BgraFrame> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let w = info.width;
    let h = info.height;
    let mut bgra = vec![0u8; (w * h * 4) as usize];
    match info.color_type {
        png::ColorType::Rgba => {
            for (s, d) in buf[..info.buffer_size()]
                .chunks_exact(4)
                .zip(bgra.chunks_exact_mut(4))
            {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = s[3];
            }
        }
        png::ColorType::Rgb => {
            for (s, d) in buf[..info.buffer_size()]
                .chunks_exact(3)
                .zip(bgra.chunks_exact_mut(4))
            {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 255;
            }
        }
        png::ColorType::Grayscale => {
            for (&g, d) in buf[..info.buffer_size()].iter().zip(bgra.chunks_exact_mut(4)) {
                d[0] = g;
                d[1] = g;
                d[2] = g;
                d[3] = 255;
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for (s, d) in buf[..info.buffer_size()]
                .chunks_exact(2)
                .zip(bgra.chunks_exact_mut(4))
            {
                d[0] = s[0];
                d[1] = s[0];
                d[2] = s[0];
                d[3] = s[1];
            }
        }
        _ => return None,
    }
    BgraFrame::from_vec(w, h, w * 4, bgra)
}

fn build_hdrop_bytes(paths: &[PathBuf]) -> Vec<u8> {
    let hdr_size = std::mem::size_of::<DROPFILES>();
    let mut wide_chars = Vec::<u16>::new();
    for p in paths {
        wide_chars.extend(p.to_string_lossy().encode_utf16());
        wide_chars.push(0);
    }
    wide_chars.push(0);

    let mut out = vec![0u8; hdr_size + wide_chars.len() * 2];
    let df = DROPFILES {
        pFiles: hdr_size as u32,
        pt: Default::default(),
        fNC: false.into(),
        fWide: true.into(),
    };
    unsafe {
        std::ptr::copy_nonoverlapping(
            (&df as *const DROPFILES) as *const u8,
            out.as_mut_ptr(),
            hdr_size,
        );
    }
    for (i, u) in wide_chars.iter().enumerate() {
        out[hdr_size + i * 2..hdr_size + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
    }
    out
}

fn parse_hdrop_bytes(bytes: &[u8]) -> Vec<PathBuf> {
    let hdr_size = std::mem::size_of::<DROPFILES>();
    if bytes.len() < hdr_size {
        return Vec::new();
    }
    let offset = u32::from_le_bytes(bytes[0..4].try_into().unwrap_or([0; 4])) as usize;
    let fwide = u32::from_le_bytes(bytes[16..20].try_into().unwrap_or([0; 4])) != 0;
    if offset >= bytes.len() {
        return Vec::new();
    }
    let payload = &bytes[offset..];
    let mut out = Vec::new();
    if fwide {
        let units: Vec<u16> = payload
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        for chunk in units.split(|&u| u == 0) {
            if chunk.is_empty() {
                break;
            }
            out.push(PathBuf::from(String::from_utf16_lossy(chunk)));
        }
    } else {
        for chunk in payload.split(|&b| b == 0) {
            if chunk.is_empty() {
                break;
            }
            out.push(PathBuf::from(String::from_utf8_lossy(chunk).into_owned()));
        }
    }
    out
}

fn decode_utf16_nul(bytes: &[u8]) -> Option<String> {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&u| u != 0)
        .collect();
    if units.is_empty() {
        None
    } else {
        Some(String::from_utf16_lossy(&units))
    }
}

fn format_cf_html(fragment: &str) -> String {
    let prefix = "<html><body><!--StartFragment-->";
    let suffix = "<!--EndFragment--></body></html>";
    let header_placeholder = "Version:0.9\r\nStartHTML:0000000000\r\nEndHTML:0000000000\r\nStartFragment:0000000000\r\nEndFragment:0000000000\r\n";
    let start_html = header_placeholder.len();
    let start_frag = start_html + prefix.len();
    let end_frag = start_frag + fragment.len();
    let end_html = end_frag + suffix.len();
    format!(
        "Version:0.9\r\nStartHTML:{start_html:010}\r\nEndHTML:{end_html:010}\r\nStartFragment:{start_frag:010}\r\nEndFragment:{end_frag:010}\r\n{prefix}{fragment}{suffix}"
    )
}

fn extract_cf_html_fragment(raw: &str) -> String {
    if let (Some(s), Some(e)) = (raw.find("<!--StartFragment-->"), raw.find("<!--EndFragment-->")) {
        let start = s + "<!--StartFragment-->".len();
        if start <= e {
            return raw[start..e].to_string();
        }
    }
    raw.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_classifier_and_dibv5_hdrop_roundtrip() {
        let settings = PinSettings::default();
        assert!(matches!(
            classify_text_payload("#0485f7", None, &settings),
            Some(ClipboardPinPayload::Color { .. })
        ));
        assert!(matches!(
            classify_text_payload(r"$$E = mc^2$$", None, &settings),
            Some(ClipboardPinPayload::Formula { .. })
        ));
        assert!(matches!(
            classify_text_payload("Hello SwiftPin", Some("<b>Hello</b>".into()), &settings),
            Some(ClipboardPinPayload::Text { html: Some(_), .. })
        ));

        let frame = RgbaFrame::new_solid(4, 3, RgbaColor::rgba(10, 20, 30, 200));
        let dib = encode_cf_dibv5_from_bgra(&frame.to_bgra());
        let decoded = decode_dib_to_bgra(&dib).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 3));
        assert_eq!(decoded.pixel_at(2, 1), Some(RgbaColor::rgba(10, 20, 30, 200)));

        let fast_png = encode_png_bytes_fast(&frame).unwrap();
        let decoded_png = decode_png_to_bgra(&fast_png).unwrap();
        assert_eq!((decoded_png.width, decoded_png.height), (4, 3));
        assert_eq!(
            decoded_png.pixel_at(1, 2),
            Some(RgbaColor::rgba(10, 20, 30, 200))
        );

        let paths = vec![PathBuf::from(r"C:\test\a.png"), PathBuf::from(r"C:\test\b.txt")];
        let hdrop = build_hdrop_bytes(&paths);
        assert_eq!(parse_hdrop_bytes(&hdrop), paths);

        // HiDPI downscale 200% -> 100% halves dimensions
        let mut hidpi = RgbaFrame::new_solid(200, 100, RgbaColor::BRAND_BLUE);
        hidpi.dpi_scale = 2.0;
        let scaled = downscale_for_hdpi_copy(&hidpi, 2.0, Some(100));
        assert_eq!((scaled.width, scaled.height), (100, 50));
    }
}
