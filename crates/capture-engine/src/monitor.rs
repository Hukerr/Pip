//! Multi-GPU virtual desktop & Per-Monitor DPI v2 display enumeration.
//!
//! Combines `EnumDisplayMonitors` + `GetMonitorInfoW` + `GetDpiForMonitor` +
//! `EnumDisplaySettingsW` with `IDXGIFactory1::EnumAdapters1` / `EnumOutputs`
//! (and `IDXGIOutput6` for HDR color-space detection) to map every physical and
//! virtual/IDD display onto its owning DXGI `(adapter_index, output_index)`.
//!
//! Zero COM/DXGI objects are retained after `enumerate_virtual_desktop()` returns.

use crate::CaptureError;
use core_types::{MonitorInfo, PhysicalRect, VirtualDesktop};
use std::collections::HashMap;
use std::mem::size_of;
use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Dxgi::Common::DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput6, DXGI_ERROR_NOT_FOUND,
};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, EnumDisplaySettingsW, GetMonitorInfoW, MonitorFromRect, DEVMODEW,
    ENUM_CURRENT_SETTINGS, HDC, HMONITOR, MONITORINFOEXW, MONITOR_DEFAULTTONULL,
};
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;
use windows::core::{BOOL, Interface, PCWSTR};

/// Sentinel value when a display has no matching DXGI output (e.g. RDP/legacy virtual display).
pub const NO_DXGI_INDEX: u32 = u32::MAX;

/// RAII guard that temporarily sets the calling thread to Per-Monitor DPI Aware v2
/// so Win32 APIs (`EnumDisplayMonitors`, `GetMonitorInfoW`, `DwmGetWindowAttribute`,
/// `GetWindowRect`, `BitBlt`) always return unvirtualized physical pixel coordinates,
/// even when invoked from a DPI-unaware test harness.
pub(crate) struct DpiAwarenessGuard {
    prev: DPI_AWARENESS_CONTEXT,
}

impl DpiAwarenessGuard {
    pub(crate) fn per_monitor_v2() -> Self {
        let prev = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        Self { prev }
    }
}

impl Drop for DpiAwarenessGuard {
    fn drop(&mut self) {
        if !self.prev.is_invalid() {
            unsafe {
                let _ = SetThreadDpiAwarenessContext(self.prev);
            }
        }
    }
}

/// Convert a null-terminated UTF-16 slice into a Rust `String`.
pub(crate) fn utf16_z_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

#[derive(Debug, Clone)]
struct RawWin32Monitor {
    hmonitor: HMONITOR,
    device_name: String,
    bounds: PhysicalRect,
    work_area: PhysicalRect,
    dpi_x: u32,
    dpi_y: u32,
    is_primary: bool,
    refresh_hz: u32,
}

#[derive(Debug, Clone, Copy)]
struct DxgiOutputMapping {
    adapter_index: u32,
    output_index: u32,
    is_hdr: bool,
}

fn rect_to_physical(r: RECT) -> PhysicalRect {
    PhysicalRect::from_ltrb(r.left, r.top, r.right, r.bottom)
}

unsafe extern "system" fn enum_monitor_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _clip: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let list = unsafe { &mut *(lparam.0 as *mut Vec<RawWin32Monitor>) };

    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    let ok = unsafe { GetMonitorInfoW(hmonitor, &mut info.monitorInfo as *mut _ as *mut _) };
    if !ok.as_bool() {
        return BOOL(1);
    }

    let device_name = utf16_z_to_string(&info.szDevice);
    let bounds = rect_to_physical(info.monitorInfo.rcMonitor);
    let work_area = rect_to_physical(info.monitorInfo.rcWork);
    let is_primary = (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0;

    let mut dpi_x: u32 = 96;
    let mut dpi_y: u32 = 96;
    unsafe {
        if GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_err()
            || dpi_x == 0
            || dpi_y == 0
        {
            dpi_x = 96;
            dpi_y = 96;
        }
    }

    let refresh_hz = query_refresh_hz(&info.szDevice);

    list.push(RawWin32Monitor {
        hmonitor,
        device_name,
        bounds,
        work_area,
        dpi_x,
        dpi_y,
        is_primary,
        refresh_hz,
    });

    BOOL(1)
}

fn query_refresh_hz(device_name_z: &[u16]) -> u32 {
    let mut dm = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    let ok = unsafe {
        EnumDisplaySettingsW(
            PCWSTR(device_name_z.as_ptr()),
            ENUM_CURRENT_SETTINGS,
            &mut dm,
        )
    };
    if ok.as_bool() && dm.dmDisplayFrequency > 0 {
        dm.dmDisplayFrequency
    } else {
        60
    }
}

/// Enumerate all DXGI adapters and their attached outputs to map `HMONITOR` / device name
/// to `(adapter_index, output_index, is_hdr)`.
fn enumerate_dxgi_mappings() -> (HashMap<isize, DxgiOutputMapping>, HashMap<String, DxgiOutputMapping>) {
    let mut by_hmon = HashMap::new();
    let mut by_name = HashMap::new();

    let factory: IDXGIFactory1 = match unsafe { CreateDXGIFactory1() } {
        Ok(f) => f,
        Err(err) => {
            tracing::warn!(%err, "CreateDXGIFactory1 failed during monitor enumeration");
            return (by_hmon, by_name);
        }
    };

    let mut adapter_idx: u32 = 0;
    loop {
        let adapter = match unsafe { factory.EnumAdapters1(adapter_idx) } {
            Ok(a) => a,
            Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(err) => {
                tracing::debug!(adapter_idx, %err, "EnumAdapters1 stopped");
                break;
            }
        };

        let mut output_idx: u32 = 0;
        loop {
            let output = match unsafe { adapter.EnumOutputs(output_idx) } {
                Ok(o) => o,
                Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(_) => break,
            };

            if let Ok(desc) = unsafe { output.GetDesc() } {
                if desc.AttachedToDesktop.as_bool() {
                    let is_hdr = output
                        .cast::<IDXGIOutput6>()
                        .ok()
                        .and_then(|o6| unsafe { o6.GetDesc1().ok() })
                        .map(|d1| d1.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020)
                        .unwrap_or(false);

                    let mapping = DxgiOutputMapping {
                        adapter_index: adapter_idx,
                        output_index: output_idx,
                        is_hdr,
                    };

                    if !desc.Monitor.is_invalid() {
                        by_hmon.entry(desc.Monitor.0 as isize).or_insert(mapping);
                    }
                    let dev = utf16_z_to_string(&desc.DeviceName).to_ascii_uppercase();
                    if !dev.is_empty() {
                        by_name.entry(dev).or_insert(mapping);
                    }
                }
            }
            output_idx += 1;
        }

        adapter_idx += 1;
    }

    // All DXGI COM interfaces drop here before returning -> 0 idle footprint.
    (by_hmon, by_name)
}

/// Enumerate all active monitors across all GPUs/DXGI adapters with Per-Monitor DPI v2
/// signed physical coordinates (supporting negative X/Y virtual desktop origins and mixed DPI).
pub fn enumerate_virtual_desktop() -> Result<VirtualDesktop, CaptureError> {
    let _dpi_guard = DpiAwarenessGuard::per_monitor_v2();

    let mut raw_monitors: Vec<RawWin32Monitor> = Vec::with_capacity(8);
    let ok = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(enum_monitor_proc),
            LPARAM((&mut raw_monitors as *mut Vec<RawWin32Monitor>) as isize),
        )
    };
    if !ok.as_bool() {
        return Err(CaptureError::Other(
            "EnumDisplayMonitors returned FALSE".into(),
        ));
    }
    if raw_monitors.is_empty() {
        return Err(CaptureError::MonitorNotFound(
            "no active displays returned by EnumDisplayMonitors".into(),
        ));
    }

    let (dxgi_by_hmon, dxgi_by_name) = enumerate_dxgi_mappings();

    let mut monitors: Vec<MonitorInfo> = raw_monitors
        .into_iter()
        .map(|rm| {
            let mapping = dxgi_by_hmon
                .get(&(rm.hmonitor.0 as isize))
                .copied()
                .or_else(|| {
                    dxgi_by_name
                        .get(&rm.device_name.to_ascii_uppercase())
                        .copied()
                });

            let (adapter_index, output_index, is_hdr) = match mapping {
                Some(m) => (m.adapter_index, m.output_index, m.is_hdr),
                None => (NO_DXGI_INDEX, NO_DXGI_INDEX, false),
            };

            MonitorInfo {
                id: 0, // assigned after deterministic sorting
                device_name: rm.device_name,
                adapter_index,
                output_index,
                bounds: rm.bounds,
                work_area: rm.work_area,
                dpi_x: rm.dpi_x,
                dpi_y: rm.dpi_y,
                is_primary: rm.is_primary,
                is_hdr,
                refresh_hz: rm.refresh_hz,
            }
        })
        .collect();

    // Deterministic ordering: primary first, then DXGI (adapter, output), then device name.
    monitors.sort_by(|a, b| {
        b.is_primary
            .cmp(&a.is_primary)
            .then_with(|| a.adapter_index.cmp(&b.adapter_index))
            .then_with(|| a.output_index.cmp(&b.output_index))
            .then_with(|| a.device_name.cmp(&b.device_name))
    });

    for (idx, m) in monitors.iter_mut().enumerate() {
        m.id = (idx + 1) as u32;
    }

    Ok(VirtualDesktop::from_monitors(monitors))
}

/// Resolve the live Win32 `HMONITOR` handle matching a `MonitorInfo` (for WGC monitor fallback).
pub(crate) fn find_hmonitor_for_monitor(target: &MonitorInfo) -> Option<HMONITOR> {
    let _dpi_guard = DpiAwarenessGuard::per_monitor_v2();

    // O(1) fast path (< 0.01 ms): resolve HMONITOR directly from physical bounds without
    // re-enumerating all monitors, DPIs, and display settings.
    let rect = RECT {
        left: target.bounds.left(),
        top: target.bounds.top(),
        right: target.bounds.right(),
        bottom: target.bounds.bottom(),
    };
    let fast_hmon = unsafe { MonitorFromRect(&rect, MONITOR_DEFAULTTONULL) };
    if !fast_hmon.is_invalid() {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if unsafe {
            GetMonitorInfoW(
                fast_hmon,
                &mut info.monitorInfo as *mut windows::Win32::Graphics::Gdi::MONITORINFO,
            )
            .as_bool()
        } {
            let name_len = info
                .szDevice
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(info.szDevice.len());
            let dev_name = String::from_utf16_lossy(&info.szDevice[..name_len]);
            let rc = info.monitorInfo.rcMonitor;
            let bounds = PhysicalRect::from_ltrb(rc.left, rc.top, rc.right, rc.bottom);
            if dev_name.eq_ignore_ascii_case(&target.device_name) || bounds == target.bounds {
                return Some(fast_hmon);
            }
        }
    }

    let mut raw_monitors: Vec<RawWin32Monitor> = Vec::with_capacity(8);
    let ok = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(enum_monitor_proc),
            LPARAM((&mut raw_monitors as *mut Vec<RawWin32Monitor>) as isize),
        )
    };
    if !ok.as_bool() {
        return None;
    }
    raw_monitors
        .iter()
        .find(|m| m.device_name.eq_ignore_ascii_case(&target.device_name))
        .or_else(|| raw_monitors.iter().find(|m| m.bounds == target.bounds))
        .map(|m| m.hmonitor)
}
