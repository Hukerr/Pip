//! Smart Window & UI Element Detector (`UiElementDetector`).
//!
//! Two-layer architecture matching PixPin's 144 FPS hover experience:
//! - **Layer 1 (Instant, < 0.01 ms)**: Z-order top-level window rect cache built via
//!   `EnumWindows` + `DwmGetWindowAttribute(DWMWA_EXTENDED_FRAME_BOUNDS / DWMWA_CLOAKED)` +
//!   `GetWindowTextW` + `QueryFullProcessImageNameW`.
//! - **Layer 2 (Async STA `IUIAutomation`)**: Dedicated STA background thread initialized
//!   **lazily** ONLY when `UiDetectionMode::DetectElements` is active, using a latest-only
//!   request slot so 144 Hz cursor movement never stalls or queues up. Torn down cleanly on
//!   `set_mode(WindowsOnly / Disabled)`, `shutdown()`, and `Drop` (zero idle RAM).

use crate::gdi::get_window_dwm_bounds;
use crate::monitor::{utf16_z_to_string, DpiAwarenessGuard};
use core_types::config::UiDetectionMode;
use core_types::{PhysicalPoint, PhysicalRect};
use parking_lot::{Condvar, Mutex, RwLock};
use std::collections::HashSet;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, POINT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationTreeWalker,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetLayeredWindowAttributes, GetWindowLongW, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, GWL_EXSTYLE,
    LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
    WS_EX_TRANSPARENT,
};
use windows::core::{BOOL, PWSTR};

/// Minimum and maximum PixPin element detection margin (pixels).
pub const MIN_ELEMENT_PADDING: i16 = -50;
pub const MAX_ELEMENT_PADDING: i16 = 999;

/// Smart window / UI element detection hit at a physical cursor coordinate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementHit {
    pub hwnd: u64,
    pub bounds: PhysicalRect,
    pub window_title: String,
    pub process_name: String,
    /// Ancestor chain from deepest UI element (index 0) to top-level window (last),
    /// enabling scroll-wheel hierarchy traversal during screenshot selection.
    pub hierarchy: Vec<PhysicalRect>,
}

#[derive(Debug, Clone)]
struct CachedWindow {
    hwnd: u64,
    bounds: PhysicalRect,
    window_title: String,
    process_name: String,
}

#[derive(Debug, Clone)]
struct UiaRequest {
    seq: u64,
    pt: PhysicalPoint,
    top_hwnd: u64,
    top_bounds: Option<PhysicalRect>,
}

#[derive(Debug, Clone)]
struct UiaResult {
    seq: u64,
    query_pt: PhysicalPoint,
    top_hwnd: u64,
    resolved_hwnd: u64,
    deepest_bounds: PhysicalRect,
    hierarchy: Vec<PhysicalRect>,
}

struct UiaShared {
    shutdown: bool,
    pending: Option<UiaRequest>,
    next_seq: u64,
    latest: Option<UiaResult>,
    completed_seq: u64,
}

struct UiaWorker {
    shared: Arc<(Mutex<UiaShared>, Condvar)>,
    handle: Option<JoinHandle<()>>,
}

impl UiaWorker {
    fn spawn() -> Self {
        let shared = Arc::new((
            Mutex::new(UiaShared {
                shutdown: false,
                pending: None,
                next_seq: 0,
                latest: None,
                completed_seq: 0,
            }),
            Condvar::new(),
        ));

        let shared_bg = Arc::clone(&shared);
        let handle = thread::Builder::new()
            .name("swiftpin-uia-sta".into())
            .spawn(move || uia_sta_worker_loop(shared_bg))
            .ok();

        Self { shared, handle }
    }

    fn submit(&self, pt: PhysicalPoint, top_hwnd: u64, top_bounds: Option<PhysicalRect>) -> u64 {
        let (lock, cvar) = &*self.shared;
        let mut st = lock.lock();
        st.next_seq = st.next_seq.wrapping_add(1).max(1);
        let seq = st.next_seq;
        st.pending = Some(UiaRequest {
            seq,
            pt,
            top_hwnd,
            top_bounds,
        });
        cvar.notify_one();
        seq
    }

    fn latest_result(&self) -> Option<UiaResult> {
        let (lock, _) = &*self.shared;
        lock.lock().latest.clone()
    }

    fn wait_for_seq(&self, target_seq: u64, timeout: Duration) -> Option<UiaResult> {
        let (lock, cvar) = &*self.shared;
        let mut st = lock.lock();
        let deadline = std::time::Instant::now() + timeout;
        while !st.shutdown && st.completed_seq < target_seq {
            let now = std::time::Instant::now();
            if now >= deadline {
                break;
            }
            let _ = cvar.wait_for(&mut st, deadline - now);
        }
        st.latest.clone()
    }

    fn shutdown(&mut self) {
        {
            let (lock, cvar) = &*self.shared;
            let mut st = lock.lock();
            st.shutdown = true;
            cvar.notify_all();
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for UiaWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn uia_sta_worker_loop(shared: Arc<(Mutex<UiaShared>, Condvar)>) {
    let _dpi_guard = DpiAwarenessGuard::per_monitor_v2();

    let com_hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let should_uninit = com_hr.is_ok();

    let uia_ctx = (|| -> windows::core::Result<(
        IUIAutomation,
        IUIAutomationTreeWalker,
        IUIAutomationElement,
    )> {
        let uia: IUIAutomation =
            unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)? };
        let walker = unsafe { uia.ControlViewWalker()? };
        let root = unsafe { uia.GetRootElement()? };
        Ok((uia, walker, root))
    })();

    let (lock, cvar) = &*shared;

    match uia_ctx {
        Ok((uia, walker, root)) => {
            loop {
                let req = {
                    let mut st = lock.lock();
                    while !st.shutdown && st.pending.is_none() {
                        cvar.wait(&mut st);
                    }
                    if st.shutdown {
                        break;
                    }
                    st.pending.take()
                };

                let Some(req) = req else {
                    continue;
                };

                let queried = query_uia_hierarchy(&uia, &walker, &root, &req);

                let mut st = lock.lock();
                if let Some(res) = queried {
                    st.latest = Some(res);
                }
                if req.seq > st.completed_seq {
                    st.completed_seq = req.seq;
                }
                cvar.notify_all();
            }

            // Explicitly release all UIA COM interfaces BEFORE CoUninitialize!
            drop(root);
            drop(walker);
            drop(uia);
        }
        Err(err) => {
            tracing::warn!(%err, "failed to initialize STA IUIAutomation worker");
            // Still drain waiters cleanly until shutdown.
            loop {
                let mut st = lock.lock();
                while !st.shutdown && st.pending.is_none() {
                    cvar.wait(&mut st);
                }
                if st.shutdown {
                    break;
                }
                if let Some(req) = st.pending.take() {
                    st.completed_seq = st.completed_seq.max(req.seq);
                    cvar.notify_all();
                }
            }
        }
    }

    if should_uninit {
        unsafe {
            CoUninitialize();
        }
    }
}

fn query_uia_hierarchy(
    uia: &IUIAutomation,
    walker: &IUIAutomationTreeWalker,
    root: &IUIAutomationElement,
    req: &UiaRequest,
) -> Option<UiaResult> {
    let elem = unsafe {
        uia.ElementFromPoint(POINT {
            x: req.pt.x,
            y: req.pt.y,
        })
    }
    .ok()?;

    let mut hierarchy: Vec<PhysicalRect> = Vec::with_capacity(12);
    let mut resolved_hwnd = req.top_hwnd;
    let mut current = elem;

    for _depth in 0..32 {
        let is_root = unsafe { uia.CompareElements(&current, root) }
            .map(|b| b.as_bool())
            .unwrap_or(false);
        if is_root {
            break;
        }

        if resolved_hwnd == 0 {
            if let Ok(native_hwnd) = unsafe { current.CurrentNativeWindowHandle() } {
                let raw = native_hwnd.0 as usize as u64;
                if raw != 0 {
                    resolved_hwnd = raw;
                }
            }
        }

        if let Ok(r) = unsafe { current.CurrentBoundingRectangle() } {
            let pr = PhysicalRect::from_ltrb(r.left, r.top, r.right, r.bottom);
            if !pr.is_empty() && pr.width < 32_768 && pr.height < 32_768 {
                if hierarchy.last().copied() != Some(pr) {
                    hierarchy.push(pr);
                }
            }
        }

        match unsafe { walker.GetParentElement(&current) } {
            Ok(parent) => current = parent,
            Err(_) => break,
        }
    }

    // Ensure the owning top-level window bounds sit at the end of the hierarchy chain.
    if let Some(top_b) = req.top_bounds {
        if hierarchy.last().copied() != Some(top_b) {
            hierarchy.push(top_b);
        }
    }

    let deepest_bounds = hierarchy.first().copied().or(req.top_bounds)?;
    Some(UiaResult {
        seq: req.seq,
        query_pt: req.pt,
        top_hwnd: req.top_hwnd,
        resolved_hwnd,
        deepest_bounds,
        hierarchy,
    })
}

// ============================================================================
// Layer-1 Fast Z-Order Top-Level Window Cache
// ============================================================================

struct HandleGuard(HANDLE);
impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn query_process_name(hwnd: HWND) -> String {
    let mut pid: u32 = 0;
    unsafe {
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 {
        return String::new();
    }
    let Ok(proc_handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
    else {
        return String::new();
    };
    let _guard = HandleGuard(proc_handle);

    let mut buf = [0u16; 512];
    let mut len = buf.len() as u32;
    let ok = unsafe {
        QueryFullProcessImageNameW(
            proc_handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok()
    };
    if !ok || len == 0 {
        return String::new();
    }
    let full = String::from_utf16_lossy(&buf[..len as usize]);
    full.rsplit(['\\', '/']).next().unwrap_or(&full).to_string()
}

fn query_window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    let len = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if len <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

fn query_window_class(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        String::new()
    } else {
        utf16_z_to_string(&buf[..len as usize])
    }
}

fn is_window_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    let ok = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast::<c_void>(),
            size_of::<u32>() as u32,
        )
        .is_ok()
    };
    ok && cloaked != 0
}

struct EnumCtx<'a> {
    out: &'a mut Vec<CachedWindow>,
    excluded: &'a HashSet<u64>,
}

unsafe extern "system" fn enum_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = unsafe { &mut *(lparam.0 as *mut EnumCtx<'_>) };
    let hwnd_u64 = hwnd.0 as usize as u64;

    if hwnd_u64 == 0 || ctx.excluded.contains(&hwnd_u64) {
        return BOOL(1);
    }
    if !unsafe { IsWindowVisible(hwnd).as_bool() } {
        return BOOL(1);
    }
    if unsafe { IsIconic(hwnd).as_bool() } {
        return BOOL(1);
    }
    if is_window_cloaked(hwnd) {
        return BOOL(1);
    }

    let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;

    // Skip invisible click-through transparent tool overlays.
    if (ex_style & WS_EX_TRANSPARENT.0) != 0 && (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
        return BOOL(1);
    }
    if (ex_style & WS_EX_LAYERED.0) != 0 {
        let mut alpha: u8 = 255;
        let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
        if unsafe { GetLayeredWindowAttributes(hwnd, None, Some(&mut alpha), Some(&mut flags)) }
            .is_ok()
            && (flags.0 & LWA_ALPHA.0) != 0
            && alpha == 0
        {
            return BOOL(1);
        }
    }

    let Some(bounds) = get_window_dwm_bounds(hwnd) else {
        return BOOL(1);
    };
    if bounds.width < 4 || bounds.height < 4 {
        return BOOL(1);
    }

    let title = query_window_title(hwnd);
    // Filter out titleless invisible desktop shell/input helper windows while keeping real
    // taskbar (`Shell_TrayWnd` / `Shell_SecondaryTrayWnd`) and visible titled windows.
    if title.is_empty() {
        let class_name = query_window_class(hwnd);
        if matches!(
            class_name.as_str(),
            "WorkerW"
                | "Progman"
                | "EdgeUiInputTopWndClass"
                | "DummyDwmListenerWindow"
                | "Windows.UI.Core.CoreWindow"
                | "ApplicationFrameInputSinkWindow"
        ) {
            return BOOL(1);
        }
    }

    let process_name = query_process_name(hwnd);
    ctx.out.push(CachedWindow {
        hwnd: hwnd_u64,
        bounds,
        window_title: title,
        process_name,
    });

    BOOL(1)
}

fn snapshot_top_level_windows(excluded: &HashSet<u64>) -> Vec<CachedWindow> {
    let _dpi = DpiAwarenessGuard::per_monitor_v2();
    let mut out = Vec::with_capacity(64);
    let mut ctx = EnumCtx {
        out: &mut out,
        excluded,
    };
    let _ = unsafe {
        EnumWindows(
            Some(enum_window_proc),
            LPARAM((&mut ctx as *mut EnumCtx<'_>) as isize),
        )
    };
    out
}

#[inline]
fn apply_padding(rect: PhysicalRect, padding: i16) -> PhysicalRect {
    if padding == 0 {
        rect
    } else {
        rect.inflate(padding as i32)
    }
}

// ============================================================================
// Public `UiElementDetector`
// ============================================================================

/// Smart Window & UI Element Detector (`EnumWindows` + `DwmGetWindowAttribute` fast layer
/// + lazily spawned async STA `IUIAutomation` worker).
pub struct UiElementDetector {
    mode: UiDetectionMode,
    padding: i16,
    excluded_hwnds: HashSet<u64>,
    windows: RwLock<Option<Vec<CachedWindow>>>,
    uia_worker: Mutex<Option<UiaWorker>>,
}

impl UiElementDetector {
    /// Construct a dormant detector with ZERO spawned threads or COM/UIA objects.
    /// `padding` is clamped to PixPin's valid range (`-50..=999`).
    pub fn new(mode: UiDetectionMode, padding: i16) -> Self {
        Self {
            mode,
            padding: padding.clamp(MIN_ELEMENT_PADDING, MAX_ELEMENT_PADDING),
            excluded_hwnds: HashSet::new(),
            windows: RwLock::new(None),
            uia_worker: Mutex::new(None),
        }
    }

    pub fn mode(&self) -> UiDetectionMode {
        self.mode
    }

    pub fn padding(&self) -> i16 {
        self.padding
    }

    pub fn set_padding(&mut self, padding: i16) {
        self.padding = padding.clamp(MIN_ELEMENT_PADDING, MAX_ELEMENT_PADDING);
    }

    /// Exclude specific HWNDs (such as SwiftPin's own capture overlay windows) from detection.
    pub fn set_excluded_hwnds(&mut self, hwnds: &[u64]) {
        self.excluded_hwnds.clear();
        self.excluded_hwnds.extend(hwnds.iter().copied());
    }

    /// Returns `true` if the background STA `IUIAutomation` worker thread is currently active.
    pub fn is_uia_worker_active(&self) -> bool {
        self.uia_worker.lock().is_some()
    }

    /// Returns the number of cached visible top-level windows currently held.
    pub fn cached_window_count(&self) -> usize {
        self.windows
            .read()
            .as_ref()
            .map(|v| v.len())
            .unwrap_or(0)
    }

    /// Snapshot the current visible Z-order top-level windows (`EnumWindows` + DWM bounds).
    pub fn refresh_window_cache(&mut self) {
        let list = snapshot_top_level_windows(&self.excluded_hwnds);
        *self.windows.write() = Some(list);
    }

    fn ensure_window_at(&self, pt: PhysicalPoint) -> Option<CachedWindow> {
        {
            let guard = self.windows.read();
            if let Some(ref list) = *guard {
                return list.iter().find(|w| w.bounds.contains(pt)).cloned();
            }
        }
        // Lazy populate if `refresh_window_cache` wasn't called yet.
        let list = snapshot_top_level_windows(&self.excluded_hwnds);
        let found = list.iter().find(|w| w.bounds.contains(pt)).cloned();
        *self.windows.write() = Some(list);
        found
    }

    fn build_window_hit(&self, win: &CachedWindow) -> ElementHit {
        let padded = apply_padding(win.bounds, self.padding);
        ElementHit {
            hwnd: win.hwnd,
            bounds: padded,
            window_title: win.window_title.clone(),
            process_name: win.process_name.clone(),
            hierarchy: vec![padded],
        }
    }

    fn build_uia_hit(&self, uia: &UiaResult, win: Option<&CachedWindow>) -> ElementHit {
        let padded_bounds = apply_padding(uia.deepest_bounds, self.padding);
        let hierarchy: Vec<PhysicalRect> = uia
            .hierarchy
            .iter()
            .map(|&r| apply_padding(r, self.padding))
            .collect();

        let (hwnd, title, proc_name) = if let Some(w) = win {
            (w.hwnd, w.window_title.clone(), w.process_name.clone())
        } else {
            let h = uia.resolved_hwnd;
            let title = if h != 0 {
                query_window_title(HWND(h as *mut c_void))
            } else {
                String::new()
            };
            let proc_name = if h != 0 {
                query_process_name(HWND(h as *mut c_void))
            } else {
                String::new()
            };
            (h, title, proc_name)
        };

        ElementHit {
            hwnd,
            bounds: padded_bounds,
            window_title: title,
            process_name: proc_name,
            hierarchy: if hierarchy.is_empty() {
                vec![padded_bounds]
            } else {
                hierarchy
            },
        }
    }

    /// Non-blocking 144 FPS detection at physical point `pt`.
    ///
    /// - `UiDetectionMode::Disabled` -> always returns `None`.
    /// - `UiDetectionMode::WindowsOnly` -> instant Layer-1 DWM top-level window hit.
    /// - `UiDetectionMode::DetectElements` -> lazily spawns STA `IUIAutomation` worker, returns
    ///   cached UIA element + ancestor hierarchy if valid for `pt`, otherwise queues an async
    ///   UIA query and immediately returns the Layer-1 DWM window hit without stalling the UI.
    pub fn detect_at(&self, pt: PhysicalPoint) -> Option<ElementHit> {
        if self.mode == UiDetectionMode::Disabled {
            return None;
        }

        let win = self.ensure_window_at(pt);
        if self.mode == UiDetectionMode::WindowsOnly {
            return win.as_ref().map(|w| self.build_window_hit(w));
        }

        // `UiDetectionMode::DetectElements`: lazily ensure STA UIA worker is running.
        let mut worker_guard = self.uia_worker.lock();
        let worker = worker_guard.get_or_insert_with(UiaWorker::spawn);

        let top_hwnd = win.as_ref().map(|w| w.hwnd).unwrap_or(0);
        let top_bounds = win.as_ref().map(|w| w.bounds);

        if let Some(latest) = worker.latest_result() {
            let same_window = latest.top_hwnd == top_hwnd || top_hwnd == 0;
            let exact_or_close =
                (latest.query_pt.x - pt.x).abs() <= 2 && (latest.query_pt.y - pt.y).abs() <= 2;
            let inside_deepest = latest.deepest_bounds.contains(pt);

            if same_window && (exact_or_close || inside_deepest) {
                if !exact_or_close {
                    // Refresh asynchronously in case cursor moved onto a smaller child inside `deepest`.
                    let _ = worker.submit(pt, top_hwnd, top_bounds);
                }
                return Some(self.build_uia_hit(&latest, win.as_ref()));
            }
        }

        // Submit latest query asynchronously and return instant Layer-1 DWM window hit (144 FPS!).
        let _ = worker.submit(pt, top_hwnd, top_bounds);
        win.as_ref().map(|w| self.build_window_hit(w))
    }

    /// Perform UI element detection at `pt`, waiting up to `timeout` for the async STA
    /// `IUIAutomation` worker to return the refined element hierarchy when in `DetectElements` mode.
    pub fn detect_at_blocking(&self, pt: PhysicalPoint, timeout: Duration) -> Option<ElementHit> {
        if self.mode == UiDetectionMode::Disabled {
            return None;
        }
        let win = self.ensure_window_at(pt);
        if self.mode == UiDetectionMode::WindowsOnly {
            return win.as_ref().map(|w| self.build_window_hit(w));
        }

        let top_hwnd = win.as_ref().map(|w| w.hwnd).unwrap_or(0);
        let top_bounds = win.as_ref().map(|w| w.bounds);

        let (seq, res) = {
            let mut worker_guard = self.uia_worker.lock();
            let worker = worker_guard.get_or_insert_with(UiaWorker::spawn);
            let seq = worker.submit(pt, top_hwnd, top_bounds);
            (seq, worker.wait_for_seq(seq, timeout))
        };

        if let Some(ref uia) = res {
            if uia.seq >= seq || uia.query_pt == pt {
                return Some(self.build_uia_hit(uia, win.as_ref()));
            }
        }
        win.as_ref().map(|w| self.build_window_hit(w))
    }

    /// Switch detection mode (`DetectElements` / `WindowsOnly` / `Disabled`).
    /// Leaving `DetectElements` immediately tears down the STA UIA worker to free memory.
    pub fn set_mode(&mut self, mode: UiDetectionMode) {
        self.mode = mode;
        if mode != UiDetectionMode::DetectElements {
            if let Some(mut worker) = self.uia_worker.lock().take() {
                worker.shutdown();
            }
        }
    }

    /// Tear down the background STA `IUIAutomation` worker thread and release cached windows.
    pub fn shutdown(&mut self) {
        if let Some(mut worker) = self.uia_worker.lock().take() {
            worker.shutdown();
        }
        *self.windows.write() = None;
    }
}

impl Drop for UiElementDetector {
    fn drop(&mut self) {
        self.shutdown();
    }
}
