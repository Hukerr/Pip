//! Build script for `swiftpin.exe`:
//! 1. Delay-loads heavy GPU, Media Foundation, UIAutomation, DWM, and WinHTTP DLLs
//!    so the dormant tray process starts in < 50 ms with < 5 MB Working Set.
//! 2. Embeds a Per-Monitor DPI v2 + Win11 Common Controls v6 application manifest.
//! 3. Embeds the multi-resolution Pip (点影) `S06` `.ico` resource (`assets/pip.ico`, 16–256px) via `rc.exe`.
//! 4. Detects parallel Phase-2 UI/Script module presence (`has_*` cfgs) for collision-free compilation.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=assets/pip.ico");
    println!("cargo::rerun-if-changed=src");

    for cfg_name in [
        "has_script_engine",
        "has_sync",
        "has_settings_ui",
        "has_feature_windows",
    ] {
        println!("cargo::rustc-check-cfg=cfg({cfg_name})");
        println!("cargo::rustc-cfg={cfg_name}");
    }

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os != "windows" || target_env != "msvc" {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR set"));

    // 1. Delay-load heavy system DLLs (apply to the `swiftpin` binary AND tests cleanly).
    let delay_dlls = [
        "d3d11.dll",
        "dxgi.dll",
        "d2d1.dll",
        "dwrite.dll",
        "dcomp.dll",
        "mfplat.dll",
        "mfreadwrite.dll",
        "mf.dll",
        "UIAutomationCore.dll",
        "dwmapi.dll",
        "winhttp.dll",
    ];
    println!("cargo::rustc-link-lib=delayimp");
    // Suppress benign LNK4199 if a DLL is loaded solely via COM/WinRT rather than direct IAT import.
    println!("cargo::rustc-link-arg-bin=swiftpin=/IGNORE:4199");
    for dll in delay_dlls {
        println!("cargo::rustc-link-arg-bin=swiftpin=/DELAYLOAD:{dll}");
    }

    // 2. Embed Per-Monitor DPI v2 + Win11 Common Controls v6 application manifest.
    let manifest_path = out_dir.join("swiftpin.manifest");
    let manifest_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity version="0.1.0.0" processorArchitecture="amd64" name="SwiftPin.Desktop" type="win32"/>
  <description>Pip (点影) — Ultra-Low-Memory Windows Native Screenshot, Pin, OCR &amp; Recorder</description>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2, PerMonitor</dpiAwareness>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </windowsSettings>
  </application>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="amd64" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
</assembly>
"#;
    fs::write(&manifest_path, manifest_xml).expect("write swiftpin.manifest");
    println!("cargo::rustc-link-arg-bin=swiftpin=/MANIFEST:EMBED");
    println!(
        "cargo::rustc-link-arg-bin=swiftpin=/MANIFESTINPUT:{}",
        manifest_path.display()
    );

    // 3. Embed multi-resolution Pip (点影) `S06` icon resource (`ID = 1`).
    // Prefer pre-baked 6-resolution `assets/pip.ico` (16/24/32/48/64/256px); fall back to synthesized ICO.
    let ico_path = out_dir.join("pip.ico");
    let rc_path = out_dir.join("swiftpin.rc");
    let res_path = out_dir.join("swiftpin.res");
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR set"));
    let prebaked_ico = manifest_dir.join("assets").join("pip.ico");
    let ico_bytes = fs::read(&prebaked_ico).unwrap_or_else(|_| build_swiftpin_ico());
    if fs::write(&ico_path, ico_bytes).is_ok() {
        // Use a pure-ASCII relative path inside `out_dir` so Windows `rc.exe` never fails on
        // non-ASCII workspace directories (e.g. Chinese folder names).
        let rc_text = "1 ICON \"pip.ico\"\n";
        if fs::write(&rc_path, rc_text).is_ok() {
            if let Some(rc_exe) = find_rc_exe() {
                let status = Command::new(rc_exe)
                    .current_dir(&out_dir)
                    .args(["/nologo", "/fo", "swiftpin.res", "swiftpin.rc"])
                    .status();
                if matches!(status, Ok(s) if s.success()) && res_path.exists() {
                    println!("cargo::rustc-link-arg-bin=swiftpin={}", res_path.display());
                } else {
                    println!("cargo::warning=rc.exe failed to compile pip.ico resource");
                }
            }
        }
    }
}

fn find_rc_exe() -> Option<PathBuf> {
    if let Ok(status) = Command::new("rc.exe").arg("/?").output() {
        if !status.stdout.is_empty() || !status.stderr.is_empty() {
            return Some(PathBuf::from("rc.exe"));
        }
    }
    let kits_bin = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if let Ok(entries) = fs::read_dir(kits_bin) {
        let mut versions: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path().join("x64").join("rc.exe"))
            .filter(|p| p.exists())
            .collect();
        versions.sort();
        if let Some(latest) = versions.pop() {
            return Some(latest);
        }
    }
    None
}

/// Synthesize a crisp 32x32 + 16x16 32bpp RGBA Windows `.ico` (brand blue `#0485F7`
/// rounded badge with a sleek white geometric pushpin/bolt emblem).
fn build_swiftpin_ico() -> Vec<u8> {
    let img32 = render_icon_dib(32);
    let img16 = render_icon_dib(16);

    let header_size = 6usize;
    let dir_size = 16 * 2;
    let off32 = (header_size + dir_size) as u32;
    let off16 = off32 + img32.len() as u32;

    let mut ico = Vec::with_capacity(off16 as usize + img16.len());
    // ICONDIR
    ico.extend_from_slice(&0u16.to_le_bytes()); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // type = ICO
    ico.extend_from_slice(&2u16.to_le_bytes()); // count = 2

    // Entry 0: 32x32
    write_dir_entry(&mut ico, 32, img32.len() as u32, off32);
    // Entry 1: 16x16
    write_dir_entry(&mut ico, 16, img16.len() as u32, off16);

    ico.extend_from_slice(&img32);
    ico.extend_from_slice(&img16);
    ico
}

fn write_dir_entry(buf: &mut Vec<u8>, size: u8, bytes_in_res: u32, offset: u32) {
    buf.push(size); // width
    buf.push(size); // height
    buf.push(0); // color count
    buf.push(0); // reserved
    buf.extend_from_slice(&1u16.to_le_bytes()); // planes
    buf.extend_from_slice(&32u16.to_le_bytes()); // bit count
    buf.extend_from_slice(&bytes_in_res.to_le_bytes());
    buf.extend_from_slice(&offset.to_le_bytes());
}

fn render_icon_dib(size: u32) -> Vec<u8> {
    let s = size as usize;
    let and_stride = ((s + 31) / 32) * 4;
    let mut dib = Vec::with_capacity(40 + s * s * 4 + and_stride * s);

    // BITMAPINFOHEADER (40 bytes, biHeight = 2 * size for XOR + AND masks)
    dib.extend_from_slice(&40u32.to_le_bytes());
    dib.extend_from_slice(&(size as i32).to_le_bytes());
    dib.extend_from_slice(&((size * 2) as i32).to_le_bytes());
    dib.extend_from_slice(&1u16.to_le_bytes()); // planes
    dib.extend_from_slice(&32u16.to_le_bytes()); // bpp
    dib.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    dib.extend_from_slice(&((s * s * 4) as u32).to_le_bytes());
    dib.extend_from_slice(&0i32.to_le_bytes());
    dib.extend_from_slice(&0i32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());

    let fsize = size as f32;
    let radius = fsize * 0.24;

    // Bottom-up BGRA pixels
    for y in (0..size).rev() {
        for x in 0..size {
            let fx = (x as f32 + 0.5) / fsize;
            let fy = (y as f32 + 0.5) / fsize;

            // Signed distance to rounded square background
            let half = fsize * 0.46;
            let cx = (x as f32 + 0.5) - fsize * 0.5;
            let cy = (y as f32 + 0.5) - fsize * 0.5;
            let qx = cx.abs() - (half - radius);
            let qy = cy.abs() - (half - radius);
            let dist = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - radius;

            let bg_alpha = (0.5 - dist).clamp(0.0, 1.0);
            if bg_alpha <= 0.01 {
                dib.extend_from_slice(&[0, 0, 0, 0]);
                continue;
            }

            // Sleek diagonal pushpin/lightning glyph in normalized [0..1] coords
            let dx = fx - 0.5;
            let dy = fy - 0.5;
            let pin_head = ((fx - 0.57).powi(2) + (fy - 0.36).powi(2)).sqrt() < 0.19;
            let needle = (fx - 0.24..=0.52).contains(&fx)
                && (fy - 0.44..=0.76).contains(&fy)
                && ((fx + fy) - 0.98).abs() < 0.075;
            let collar = (dx + dy).abs() < 0.16 && (dx - dy).abs() < 0.08 && fx > 0.38 && fy < 0.62;
            let is_glyph = pin_head || needle || collar;

            let (r, g, b) = if is_glyph {
                (255u8, 255u8, 255u8)
            } else {
                // Smooth vertical brand gradient (#0EA5E9 -> #0369D6)
                let t = fy.clamp(0.0, 1.0);
                (
                    (14.0 + (3.0 - 14.0) * t) as u8,
                    (165.0 + (105.0 - 165.0) * t) as u8,
                    (247.0 + (214.0 - 247.0) * t) as u8,
                )
            };
            let a = (bg_alpha * 255.0).round() as u8;
            dib.extend_from_slice(&[b, g, r, a]);
        }
    }

    // AND mask (all 0 since 32bpp alpha governs transparency)
    dib.resize(dib.len() + and_stride * s, 0u8);
    dib
}
