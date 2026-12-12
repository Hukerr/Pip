//! Zero-copy `Arc<[u8]>` pixel frame buffers (`BgraFrame`, `RgbaFrame`), pixel sampling,
//! cropping, real-time pin image transforms, and HDR filter configuration.

use crate::color::RgbaColor;
use crate::geometry::{PhysicalPoint, PhysicalRect};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Memory layout of an uncompressed 32-bit pixel frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PixelFormat {
    /// Native Windows DXGI / Direct2D / GDI 32bpp premultiplied/straight BGRA order.
    #[default]
    Bgra8,
    /// Standard RGBA8 order (used by PNG/WebP/GIF/OCR encoders).
    Rgba8,
}

/// HDR capture tone-mapping filter mode (`Windows-only`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum HdrFilterMode {
    #[default]
    Standard,
    Video,
}

/// Real-time non-destructive image transform applied to Image / Window Pins (`1–8`, `0` reset).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ImageTransform {
    /// Clockwise 90-degree rotation count (`0..=3`).
    pub rotation_steps: u8,
    pub flip_h: bool,
    pub flip_v: bool,
    pub grayscale: bool,
    pub invert: bool,
    /// Brightness delta in percent (`-100..=100`, keys `7`/`8` adjust by `±10`).
    pub brightness_percent: i16,
}

impl ImageTransform {
    pub fn is_identity(&self) -> bool {
        (self.rotation_steps % 4) == 0
            && !self.flip_h
            && !self.flip_v
            && !self.grayscale
            && !self.invert
            && self.brightness_percent == 0
    }

    pub fn rotate_cw(&mut self) {
        self.rotation_steps = (self.rotation_steps + 1) % 4;
    }

    pub fn rotate_ccw(&mut self) {
        self.rotation_steps = (self.rotation_steps + 3) % 4;
    }

    pub fn toggle_flip_h(&mut self) {
        self.flip_h = !self.flip_h;
    }

    pub fn toggle_flip_v(&mut self) {
        self.flip_v = !self.flip_v;
    }

    pub fn toggle_grayscale(&mut self) {
        self.grayscale = !self.grayscale;
    }

    pub fn toggle_invert(&mut self) {
        self.invert = !self.invert;
    }

    pub fn adjust_brightness(&mut self, delta_percent: i16) {
        self.brightness_percent = (self.brightness_percent + delta_percent).clamp(-100, 100);
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Shared zero-copy BGRA8 pixel buffer matching DXGI / D2D1 / GDI `DXGI_FORMAT_B8G8R8A8_UNORM`.
#[derive(Debug, Clone)]
pub struct BgraFrame {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub data: Arc<[u8]>,
    pub origin: PhysicalPoint,
    pub dpi_scale: f32,
    pub hdr_applied: bool,
}

impl BgraFrame {
    pub fn from_vec(width: u32, height: u32, stride: u32, bytes: Vec<u8>) -> Option<Self> {
        let min_stride = width.checked_mul(4)?;
        if stride < min_stride {
            return None;
        }
        let needed = (stride as usize).checked_mul(height as usize)?;
        if bytes.len() < needed {
            return None;
        }
        Some(Self {
            width,
            height,
            stride,
            data: Arc::from(bytes),
            origin: PhysicalPoint::default(),
            dpi_scale: 1.0,
            hdr_applied: false,
        })
    }

    pub fn new_solid(width: u32, height: u32, color: RgbaColor) -> Self {
        let stride = width * 4;
        let mut buf = vec![0u8; (stride as usize) * (height as usize)];
        for px in buf.chunks_exact_mut(4) {
            px[0] = color.b;
            px[1] = color.g;
            px[2] = color.r;
            px[3] = color.a;
        }
        Self {
            width,
            height,
            stride,
            data: Arc::from(buf),
            origin: PhysicalPoint::default(),
            dpi_scale: 1.0,
            hdr_applied: false,
        }
    }

    pub fn byte_len(&self) -> usize {
        self.data.len()
    }

    pub fn pixel_at(&self, x: u32, y: u32) -> Option<RgbaColor> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let idx = (y as usize) * (self.stride as usize) + (x as usize) * 4;
        Some(RgbaColor::rgba(
            self.data[idx + 2],
            self.data[idx + 1],
            self.data[idx],
            self.data[idx + 3],
        ))
    }

    pub fn crop(&self, rect: PhysicalRect) -> Option<Self> {
        let bounds = PhysicalRect::new(0, 0, self.width, self.height);
        let clipped = rect.intersection(bounds)?;
        let out_stride = clipped.width * 4;
        let mut out = vec![0u8; (out_stride as usize) * (clipped.height as usize)];
        for row in 0..clipped.height {
            let src_y = (clipped.y as u32 + row) as usize;
            let src_off = src_y * (self.stride as usize) + (clipped.x as usize) * 4;
            let dst_off = (row as usize) * (out_stride as usize);
            out[dst_off..dst_off + out_stride as usize]
                .copy_from_slice(&self.data[src_off..src_off + out_stride as usize]);
        }
        Some(Self {
            width: clipped.width,
            height: clipped.height,
            stride: out_stride,
            data: Arc::from(out),
            origin: self.origin.offset(clipped.x, clipped.y),
            dpi_scale: self.dpi_scale,
            hdr_applied: self.hdr_applied,
        })
    }

    pub fn to_rgba(&self) -> RgbaFrame {
        let out_stride = self.width * 4;
        let mut out = vec![0u8; (out_stride as usize) * (self.height as usize)];
        for y in 0..self.height as usize {
            let src_row = &self.data[y * self.stride as usize..y * self.stride as usize + (self.width as usize) * 4];
            let dst_row = &mut out[y * out_stride as usize..(y + 1) * out_stride as usize];
            for (s, d) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = s[3];
            }
        }
        RgbaFrame {
            width: self.width,
            height: self.height,
            stride: out_stride,
            data: Arc::from(out),
            origin: self.origin,
            dpi_scale: self.dpi_scale,
            hdr_applied: self.hdr_applied,
        }
    }

    /// Apply rotation, flips, grayscale, invert, and brightness adjustments.
    pub fn apply_transform(&self, tf: &ImageTransform) -> Self {
        if tf.is_identity() {
            return self.clone();
        }
        let steps = tf.rotation_steps % 4;
        let (out_w, out_h) = if steps % 2 == 1 {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        };
        let out_stride = out_w * 4;
        let mut out = vec![0u8; (out_stride as usize) * (out_h as usize)];
        let bright_scale = 1.0 + (tf.brightness_percent as f32 / 100.0);

        for sy in 0..self.height {
            for sx in 0..self.width {
                let sidx = (sy as usize) * (self.stride as usize) + (sx as usize) * 4;
                let mut b = self.data[sidx];
                let mut g = self.data[sidx + 1];
                let mut r = self.data[sidx + 2];
                let a = self.data[sidx + 3];

                if tf.grayscale {
                    let y_luma =
                        (0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32).round() as u8;
                    r = y_luma;
                    g = y_luma;
                    b = y_luma;
                }
                if tf.invert {
                    r = 255 - r;
                    g = 255 - g;
                    b = 255 - b;
                }
                if tf.brightness_percent != 0 {
                    r = (r as f32 * bright_scale).clamp(0.0, 255.0).round() as u8;
                    g = (g as f32 * bright_scale).clamp(0.0, 255.0).round() as u8;
                    b = (b as f32 * bright_scale).clamp(0.0, 255.0).round() as u8;
                }

                // Apply rotation then flip in destination coordinates
                let (mut dx, mut dy) = match steps {
                    1 => (self.height - 1 - sy, sx),
                    2 => (self.width - 1 - sx, self.height - 1 - sy),
                    3 => (sy, self.width - 1 - sx),
                    _ => (sx, sy),
                };
                if tf.flip_h {
                    dx = out_w - 1 - dx;
                }
                if tf.flip_v {
                    dy = out_h - 1 - dy;
                }

                let didx = (dy as usize) * (out_stride as usize) + (dx as usize) * 4;
                out[didx] = b;
                out[didx + 1] = g;
                out[didx + 2] = r;
                out[didx + 3] = a;
            }
        }

        Self {
            width: out_w,
            height: out_h,
            stride: out_stride,
            data: Arc::from(out),
            origin: self.origin,
            dpi_scale: self.dpi_scale,
            hdr_applied: self.hdr_applied,
        }
    }
}

/// Shared zero-copy RGBA8 pixel buffer (for PNG, WebP, GIF, OCR, barcode, and CPU algorithms).
#[derive(Debug, Clone)]
pub struct RgbaFrame {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub data: Arc<[u8]>,
    pub origin: PhysicalPoint,
    pub dpi_scale: f32,
    pub hdr_applied: bool,
}

impl RgbaFrame {
    pub fn from_vec(width: u32, height: u32, stride: u32, bytes: Vec<u8>) -> Option<Self> {
        let min_stride = width.checked_mul(4)?;
        if stride < min_stride {
            return None;
        }
        let needed = (stride as usize).checked_mul(height as usize)?;
        if bytes.len() < needed {
            return None;
        }
        Some(Self {
            width,
            height,
            stride,
            data: Arc::from(bytes),
            origin: PhysicalPoint::default(),
            dpi_scale: 1.0,
            hdr_applied: false,
        })
    }

    pub fn new_solid(width: u32, height: u32, color: RgbaColor) -> Self {
        let stride = width * 4;
        let mut buf = vec![0u8; (stride as usize) * (height as usize)];
        for px in buf.chunks_exact_mut(4) {
            px[0] = color.r;
            px[1] = color.g;
            px[2] = color.b;
            px[3] = color.a;
        }
        Self {
            width,
            height,
            stride,
            data: Arc::from(buf),
            origin: PhysicalPoint::default(),
            dpi_scale: 1.0,
            hdr_applied: false,
        }
    }

    pub fn pixel_at(&self, x: u32, y: u32) -> Option<RgbaColor> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let idx = (y as usize) * (self.stride as usize) + (x as usize) * 4;
        Some(RgbaColor::rgba(
            self.data[idx],
            self.data[idx + 1],
            self.data[idx + 2],
            self.data[idx + 3],
        ))
    }

    pub fn crop(&self, rect: PhysicalRect) -> Option<Self> {
        let bounds = PhysicalRect::new(0, 0, self.width, self.height);
        let clipped = rect.intersection(bounds)?;
        let out_stride = clipped.width * 4;
        let mut out = vec![0u8; (out_stride as usize) * (clipped.height as usize)];
        for row in 0..clipped.height {
            let src_y = (clipped.y as u32 + row) as usize;
            let src_off = src_y * (self.stride as usize) + (clipped.x as usize) * 4;
            let dst_off = (row as usize) * (out_stride as usize);
            out[dst_off..dst_off + out_stride as usize]
                .copy_from_slice(&self.data[src_off..src_off + out_stride as usize]);
        }
        Some(Self {
            width: clipped.width,
            height: clipped.height,
            stride: out_stride,
            data: Arc::from(out),
            origin: self.origin.offset(clipped.x, clipped.y),
            dpi_scale: self.dpi_scale,
            hdr_applied: self.hdr_applied,
        })
    }

    pub fn to_bgra(&self) -> BgraFrame {
        let out_stride = self.width * 4;
        let mut out = vec![0u8; (out_stride as usize) * (self.height as usize)];
        for y in 0..self.height as usize {
            let src_row = &self.data[y * self.stride as usize..y * self.stride as usize + (self.width as usize) * 4];
            let dst_row = &mut out[y * out_stride as usize..(y + 1) * out_stride as usize];
            for (s, d) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = s[3];
            }
        }
        BgraFrame {
            width: self.width,
            height: self.height,
            stride: out_stride,
            data: Arc::from(out),
            origin: self.origin,
            dpi_scale: self.dpi_scale,
            hdr_applied: self.hdr_applied,
        }
    }

    pub fn apply_transform(&self, tf: &ImageTransform) -> Self {
        if tf.is_identity() {
            return self.clone();
        }
        self.to_bgra().apply_transform(tf).to_rgba()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgra_rgba_roundtrip_and_transform() {
        let mut data = vec![0u8; 2 * 1 * 4];
        // Pixel (0,0) = Red (B=0, G=0, R=200, A=255), Pixel (1,0) = Blue (B=100, G=50, R=0, A=255)
        data[0..4].copy_from_slice(&[0, 0, 200, 255]);
        data[4..8].copy_from_slice(&[100, 50, 0, 255]);
        let frame = BgraFrame::from_vec(2, 1, 8, data).unwrap();
        assert_eq!(frame.pixel_at(0, 0), Some(RgbaColor::rgb(200, 0, 0)));
        assert_eq!(frame.pixel_at(1, 0), Some(RgbaColor::rgb(0, 50, 100)));

        let rgba = frame.to_rgba();
        assert_eq!(rgba.pixel_at(0, 0), Some(RgbaColor::rgb(200, 0, 0)));
        assert_eq!(rgba.to_bgra().pixel_at(1, 0), Some(RgbaColor::rgb(0, 50, 100)));

        let mut tf = ImageTransform::default();
        tf.rotate_cw();
        tf.toggle_invert();
        let rot = frame.apply_transform(&tf);
        assert_eq!((rot.width, rot.height), (1, 2));
        // (0,0) -> (0,0) inverted red = (55, 255, 255)
        assert_eq!(rot.pixel_at(0, 0), Some(RgbaColor::rgb(55, 255, 255)));
        // (1,0) -> (0,1) inverted (0,50,100) = (255, 205, 155)
        assert_eq!(rot.pixel_at(0, 1), Some(RgbaColor::rgb(255, 205, 155)));
    }
}
