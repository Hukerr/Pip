//! 4-State Zero-Idle-Footprint Residency State Machine & Live Process Memory Telemetry.
//!
//! States:
//! - `DormantTray`: Zero GPU/COM/OCR/MF contexts loaded; working set trimmed (< 5-10 MB).
//! - `ActiveSession`: Capture overlay, long screenshot, recording, or OCR active.
//! - `PinsActive`: Active pins on desktop; capture GPU contexts released immediately.
//! - `WarmGraceTtl`: 0 active sessions and 0 pins; keeps D3D11/D2D1 warm during TTL
//!   (default 60s under `UltraLowMemory`) for instant `< 8-16 ms` repeated capture,
//!   then releases all GPU/COM contexts and trims working set back to `DormantTray`.

use core_types::ResidencyProfile;
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GetProcessHeaps, HeapCompact, HEAP_FLAGS};
use windows::Win32::System::ProcessStatus::{
    EmptyWorkingSet, GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};

/// Heavy delay-loaded system DLLs that MUST NOT be loaded while dormant in the tray.
pub const HEAVY_DELAY_DLLS: &[&str] = &[
    "d3d11.dll",
    "dxgi.dll",
    "d2d1.dll",
    "dwrite.dll",
    "dcomp.dll",
    "mfplat.dll",
    "mfreadwrite.dll",
    "mf.dll",
    "UIAutomationCore.dll",
    "Windows.Media.Ocr.dll",
    "winhttp.dll",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResidencyState {
    DormantTray,
    ActiveSession,
    PinsActive { pin_count: usize },
    WarmGraceTtl { since: Instant, ttl_secs: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReaperAction {
    None,
    /// Park capture-only contexts warm (release DXGI duplication + CPU buffers, keep D3D11 devices
    /// and staging textures warm for `< 22 ms` repeat triggers) while keeping pins alive.
    ReleaseCaptureOnly,
    /// Drop all GPU/D2D/DWrite/UIA/OCR/MF resources and trim the OS working set.
    ReleaseAllAndTrim,
}

/// Manages lifecycle transitions between active, warm-standby, and dormant ultra-low-RAM states.
#[derive(Debug, Clone)]
pub struct MemoryReaper {
    profile: ResidencyProfile,
    trim_on_idle: bool,
    state: ResidencyState,
    active_sessions: usize,
    active_pins: usize,
}

impl MemoryReaper {
    pub fn new(profile: ResidencyProfile, trim_on_idle: bool) -> Self {
        Self {
            profile,
            trim_on_idle,
            state: ResidencyState::DormantTray,
            active_sessions: 0,
            active_pins: 0,
        }
    }

    pub fn state(&self) -> ResidencyState {
        self.state
    }

    pub fn profile(&self) -> ResidencyProfile {
        self.profile
    }

    pub fn set_profile(&mut self, profile: ResidencyProfile, trim_on_idle: bool, now: Instant) {
        self.profile = profile;
        self.trim_on_idle = trim_on_idle;
        if let ResidencyState::WarmGraceTtl { .. } = self.state {
            if let ResidencyProfile::UltraLowMemory { idle_ttl_secs } = self.profile {
                self.state = ResidencyState::WarmGraceTtl {
                    since: now,
                    ttl_secs: idle_ttl_secs,
                };
            }
        }
    }

    pub fn on_session_start(&mut self) {
        self.active_sessions = self.active_sessions.saturating_add(1);
        self.state = ResidencyState::ActiveSession;
    }

    pub fn on_session_end(&mut self, active_pins: usize, now: Instant) -> ReaperAction {
        self.active_sessions = self.active_sessions.saturating_sub(1);
        self.active_pins = active_pins;
        if self.active_sessions > 0 {
            self.state = ResidencyState::ActiveSession;
            return ReaperAction::None;
        }
        if self.active_pins > 0 {
            self.state = ResidencyState::PinsActive {
                pin_count: self.active_pins,
            };
            return ReaperAction::ReleaseCaptureOnly;
        }
        match self.profile {
            ResidencyProfile::UltraLowMemory { idle_ttl_secs } => {
                if idle_ttl_secs == 0 {
                    self.state = ResidencyState::DormantTray;
                    return ReaperAction::ReleaseAllAndTrim;
                }
                self.state = ResidencyState::WarmGraceTtl {
                    since: now,
                    ttl_secs: idle_ttl_secs,
                };
                ReaperAction::ReleaseCaptureOnly
            }
            ResidencyProfile::HotStandby => {
                // Release DXGI duplication so MPO/games stay unaffected, keep D3D11/D2D1 warm.
                self.state = ResidencyState::WarmGraceTtl {
                    since: now,
                    ttl_secs: u32::MAX,
                };
                ReaperAction::ReleaseCaptureOnly
            }
        }
    }

    pub fn on_pin_count_changed(&mut self, active_pins: usize, now: Instant) -> ReaperAction {
        self.active_pins = active_pins;
        if self.active_sessions > 0 {
            return ReaperAction::None;
        }
        if active_pins > 0 {
            self.state = ResidencyState::PinsActive {
                pin_count: active_pins,
            };
            return ReaperAction::None;
        }
        match self.state {
            ResidencyState::DormantTray => ReaperAction::None,
            _ => match self.profile {
                ResidencyProfile::UltraLowMemory { idle_ttl_secs } => {
                    if idle_ttl_secs == 0 {
                        self.state = ResidencyState::DormantTray;
                        ReaperAction::ReleaseAllAndTrim
                    } else {
                        self.state = ResidencyState::WarmGraceTtl {
                            since: now,
                            ttl_secs: idle_ttl_secs,
                        };
                        ReaperAction::None
                    }
                }
                ResidencyProfile::HotStandby => {
                    self.state = ResidencyState::WarmGraceTtl {
                        since: now,
                        ttl_secs: u32::MAX,
                    };
                    ReaperAction::None
                }
            },
        }
    }

    /// Periodic lightweight tick (e.g. every 5 seconds ONLY when in `WarmGraceTtl`).
    pub fn tick(&mut self, now: Instant) -> ReaperAction {
        if let ResidencyState::WarmGraceTtl { since, ttl_secs } = self.state {
            if matches!(self.profile, ResidencyProfile::UltraLowMemory { .. })
                && now.saturating_duration_since(since) >= Duration::from_secs(ttl_secs as u64)
            {
                self.state = ResidencyState::DormantTray;
                return ReaperAction::ReleaseAllAndTrim;
            }
        }
        ReaperAction::None
    }

    pub fn force_dormant(&mut self) -> ReaperAction {
        self.active_sessions = 0;
        self.active_pins = 0;
        self.state = ResidencyState::DormantTray;
        ReaperAction::ReleaseAllAndTrim
    }

    pub fn should_trim_working_set(&self) -> bool {
        self.trim_on_idle
    }
}

/// Query current process `(working_set_bytes, private_usage_bytes)`.
pub fn query_process_memory_bytes() -> (usize, usize) {
    unsafe {
        let mut pmc = PROCESS_MEMORY_COUNTERS_EX::default();
        if GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut pmc as *mut _ as *mut _,
            std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        )
        .is_ok()
        {
            (pmc.WorkingSetSize, pmc.PrivateUsage)
        } else {
            (0, 0)
        }
    }
}

/// Query current process `(working_set_kb, private_usage_kb)`.
pub fn query_process_memory_kb() -> (usize, usize) {
    let (ws, priv_b) = query_process_memory_bytes();
    (ws / 1024, priv_b / 1024)
}

/// Compact all Win32/CRT heaps in this process to decommit fragmented freed pages back to the OS.
/// Returns the number of heaps compacted.
pub fn compact_process_heaps() -> usize {
    unsafe {
        let mut heaps = [HANDLE::default(); 32];
        let count = GetProcessHeaps(&mut heaps) as usize;
        let to_compact = count.min(heaps.len());
        let mut compacted = 0usize;
        for &h in heaps.iter().take(to_compact) {
            if !h.is_invalid() {
                let _ = HeapCompact(h, HEAP_FLAGS(0));
                compacted += 1;
            }
        }
        compacted
    }
}

/// Compact all process heaps and trim unused pages from the Windows working set cleanly.
pub fn trim_working_set() -> bool {
    let _ = compact_process_heaps();
    unsafe {
        let proc = GetCurrentProcess();
        let ok1 = EmptyWorkingSet(proc).is_ok();
        let ok2 = SetProcessWorkingSetSize(proc, usize::MAX, usize::MAX).is_ok();
        ok1 || ok2
    }
}

/// Inspect which heavy delay-loaded system DLLs are currently mapped into this process
/// without triggering a load (`GetModuleHandleW` checks loaded modules only).
pub fn list_loaded_heavy_dlls() -> Vec<String> {
    let mut loaded = Vec::new();
    for &dll in HEAVY_DELAY_DLLS {
        let wide: Vec<u16> = dll.encode_utf16().chain(std::iter::once(0)).collect();
        let present = unsafe { GetModuleHandleW(PCWSTR(wide.as_ptr())).is_ok() };
        if present {
            loaded.push(dll.to_string());
        }
    }
    loaded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_state_residency_transitions() {
        let t0 = Instant::now();
        let mut reaper = MemoryReaper::new(
            ResidencyProfile::UltraLowMemory { idle_ttl_secs: 60 },
            true,
        );
        assert_eq!(reaper.state(), ResidencyState::DormantTray);

        reaper.on_session_start();
        assert_eq!(reaper.state(), ResidencyState::ActiveSession);

        // Session ends with 1 pin open -> PinsActive, release capture only
        assert_eq!(reaper.on_session_end(1, t0), ReaperAction::ReleaseCaptureOnly);
        assert_eq!(reaper.state(), ResidencyState::PinsActive { pin_count: 1 });

        // Last pin closes -> WarmGraceTtl
        assert_eq!(reaper.on_pin_count_changed(0, t0), ReaperAction::None);
        assert!(matches!(reaper.state(), ResidencyState::WarmGraceTtl { .. }));

        // Before TTL expires -> None
        assert_eq!(reaper.tick(t0 + Duration::from_secs(30)), ReaperAction::None);
        // After TTL expires -> ReleaseAllAndTrim + DormantTray
        assert_eq!(
            reaper.tick(t0 + Duration::from_secs(61)),
            ReaperAction::ReleaseAllAndTrim
        );
        assert_eq!(reaper.state(), ResidencyState::DormantTray);

        assert!(compact_process_heaps() >= 1);
        assert!(trim_working_set());
        let (ws_kb, priv_kb) = query_process_memory_kb();
        assert!(ws_kb > 0 && priv_kb > 0);
    }
}
