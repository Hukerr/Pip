//! Overlay timings are CPU wall times. No pixels, window titles, pointer positions
//! or device paths are collected. Only a short text report survives teardown.

use crate::gpu_ctx::AdapterSelection;
use crate::{GpuContext, MonitorSwapChain};
use core_types::MonitorInfo;
use std::fmt::Write;
use std::time::{Duration, Instant};

const WINDOW: usize = 512;

#[derive(Clone, Copy)]
struct Sample {
    draw_us: u32,
    present_us: u32,
}

#[derive(Default)]
pub(super) struct FrameStats {
    attempts: u64,
    busy: u64,
    samples: Vec<Sample>,
    deferred: Option<Instant>,
    max_defer: Duration,
}

impl FrameStats {
    pub(super) fn new() -> Self {
        Self {
            samples: Vec::with_capacity(WINDOW),
            ..Self::default()
        }
    }

    pub(super) fn defer(&mut self, now: Instant) {
        self.deferred.get_or_insert(now);
    }

    pub(super) fn record(
        &mut self,
        start: Instant,
        present: Instant,
        end: Instant,
        accepted: bool,
    ) {
        if let Some(since) = self.deferred.take() {
            self.max_defer = self.max_defer.max(start.duration_since(since));
        }
        if !accepted {
            self.defer(end);
        }
        let micros = |d: Duration| d.as_micros().min(u32::MAX as u128) as u32;
        let sample = Sample {
            draw_us: micros(present.duration_since(start)),
            present_us: micros(end.duration_since(present)),
        };
        if self.samples.len() < WINDOW {
            self.samples.push(sample);
        } else {
            self.samples[self.attempts as usize % WINDOW] = sample;
        }
        self.attempts += 1;
        self.busy += u64::from(!accepted);
    }

    pub(super) fn append_report(
        &self,
        text: &mut String,
        index: usize,
        monitor: &MonitorInfo,
        chain: &MonitorSwapChain,
        wait_failed: bool,
    ) {
        let hdr = if monitor.is_hdr {
            "开"
        } else if monitor.adapter_index == u32::MAX || monitor.output_index == u32::MAX {
            "未知"
        } else {
            "未检测到"
        };
        let _ = writeln!(
            text,
            "屏幕 {}  {}×{}  {} Hz  HDR {}  DPI {}",
            index + 1,
            monitor.bounds.width,
            monitor.bounds.height,
            monitor.refresh_hz,
            hdr,
            monitor.dpi_x
        );
        let (effect, limit) = chain.presentation_info();
        let alpha = if chain.alpha_mode_opaque {
            "IGNORE"
        } else {
            "PREMULTIPLIED"
        };
        let pacing = if wait_failed {
            "等待异常，已切换定时调度"
        } else if chain.latency_handle.is_some() {
            "DXGI 等待对象"
        } else {
            "定时调度"
        };
        let limit = limit.map_or_else(|| "未知".to_string(), |n| n.to_string());
        let _ = writeln!(text, "  {effect} / {alpha} / {pacing} / 最大帧延迟 {limit}");
        self.append_timings(text);
    }

    fn append_timings(&self, text: &mut String) {
        let _ = writeln!(
            text,
            "  已提交 {} 帧，队列忙 {} 次，最长调度等待 {:.3} ms，最近 {} 次提交尝试",
            self.attempts - self.busy,
            self.busy,
            self.max_defer.as_secs_f64() * 1000.0,
            self.samples.len()
        );
        if self.samples.is_empty() {
            return;
        }
        let mut values = [0u32; WINDOW];
        let mut row = |name: &str, metric: fn(&Sample) -> u32| {
            let values = &mut values[..self.samples.len()];
            for (dst, sample) in values.iter_mut().zip(&self.samples) {
                *dst = metric(sample);
            }
            values.sort_unstable();
            let ms = |p: usize| values[(values.len() * p).div_ceil(100) - 1] as f64 / 1000.0;
            let _ = writeln!(
                text,
                "  {name}  P50 {:.3}  P95 {:.3}  最大 {:.3} ms",
                ms(50),
                ms(95),
                ms(100)
            );
        };
        row("绘制", |s| s.draw_us);
        row("Present", |s| s.present_us);
        row("绘制 + Present", |s| {
            s.draw_us.saturating_add(s.present_us)
        });
    }
}

pub(super) fn report_header(gpu: &GpuContext) -> String {
    let (adapter, selection, hardware_failure) = gpu.renderer_info();
    renderer_report(&adapter, selection, hardware_failure)
}

fn renderer_report(
    adapter: &str,
    selection: AdapterSelection,
    hardware_failure: Option<windows::core::HRESULT>,
) -> String {
    let mode = match hardware_failure {
        Some(hr) => format!("WARP 软件渲染（硬件初始化失败 0x{:08X}）", hr.0),
        None if adapter.is_empty() => "设备未就绪".into(),
        None => "D3D11 硬件渲染".into(),
    };
    let route = match selection {
        AdapterSelection::Default if adapter.is_empty() => "未初始化".into(),
        AdapterSelection::Default => "系统默认".into(),
        AdapterSelection::NoPhysicalOutput => "未匹配可用物理输出，使用系统默认".into(),
        AdapterSelection::Display(index) => format!("目标屏幕所在的 DXGI 适配器 #{index}"),
        AdapterSelection::DisplayFailed(index, hr) => {
            format!("目标适配器 #{index} 初始化失败 0x{:08X}，回退到系统默认", hr.0)
        }
    };
    format!(
        "SwiftPin v{} 截图性能诊断\n渲染设备  {adapter}  {mode}\n适配器选择  {route}\n耗时为 CPU 侧调用时长，不含显示器上屏时间。\n",
        env!("CARGO_PKG_VERSION")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_distinguishes_target_default_and_warp() {
        use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG};

        let chosen = renderer_report("GPU", AdapterSelection::Display(1), None);
        assert!(chosen.contains("目标屏幕所在的 DXGI 适配器 #1"));
        assert!(!chosen.contains("WARP"));
        let unmatched = renderer_report("GPU", AdapterSelection::NoPhysicalOutput, None);
        assert!(unmatched.contains("未匹配可用物理输出"));
        let failed = AdapterSelection::DisplayFailed(2, E_INVALIDARG);
        let hardware = renderer_report("GPU", failed, None);
        assert!(hardware.contains("目标适配器 #2 初始化失败 0x80070057"));
        assert!(hardware.contains("D3D11 硬件渲染"));
        let warp = renderer_report("Basic Render Driver", failed, Some(E_FAIL));
        assert!(warp.contains("0x80070057"));
        assert!(warp.contains("WARP 软件渲染（硬件初始化失败 0x80004005）"));
    }

    #[test]
    fn timings_keep_recent_samples_and_session_wide_counts() {
        let mut stats = FrameStats::new();
        let start = Instant::now();
        let ms = Duration::from_millis(1);
        stats.record(start, start + 99 * ms, start + 100 * ms, false);
        for i in 0..WINDOW {
            let t = start + (108 + i as u32 * 10) * ms;
            stats.record(t, t + ms, t + 3 * ms, true);
        }
        let mut text = String::new();
        stats.append_timings(&mut text);
        assert!(text.contains("已提交 512 帧，队列忙 1 次"));
        assert!(text.contains("8.000 ms"));
        assert!(text.contains("绘制 + Present  P50 3.000  P95 3.000  最大 3.000 ms"));
        assert!(!text.contains("99.000"));
    }

    #[test]
    fn empty_session_has_no_percentiles() {
        let mut text = String::new();
        FrameStats::new().append_timings(&mut text);
        assert!(text.contains("已提交 0 帧"));
        assert!(!text.contains("P95"));
    }
}
