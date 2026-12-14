//! Smart window and UI element detection. Hover first consults a Z-order snapshot of
//! external windows. A lazy MTA worker refines only the latest hit, walking cached
//! children from that HWND so a fullscreen overlay cannot intercept the query.

use crate::gdi::get_window_dwm_bounds;
use crate::monitor::{utf16_z_to_string, DpiAwarenessGuard};
use core_types::config::UiDetectionMode;
use core_types::{PhysicalPoint, PhysicalRect};
use parking_lot::{Condvar, Mutex, RwLock};
use std::collections::HashSet;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest,
    IUIAutomationElement, TreeScope, TreeScope_Children, TreeScope_Element,
    UIA_BoundingRectanglePropertyId, UIA_NativeWindowHandlePropertyId, UIA_ProcessIdPropertyId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetDesktopWindow, GetLayeredWindowAttributes, GetShellWindow,
    GetWindowLongW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible,
    PostMessageW, GWL_EXSTYLE, LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, WS_EX_LAYERED,
    WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};
use windows::core::{Interface, BOOL, PWSTR};

/// Minimum and maximum PixPin element detection margin (pixels).
pub const MIN_ELEMENT_PADDING: i16 = -50;
pub const MAX_ELEMENT_PADDING: i16 = 999;

// UIA2 timeouts bound individual provider calls where supported. The shorter
// cooperative budget below limits how many calls we start for a single hover.
const UIA_CONNECTION_TIMEOUT_MS: u32 = 100;
const UIA_TRANSACTION_TIMEOUT_MS: u32 = 100;
const UIA_DRILLDOWN_BUDGET: Duration = Duration::from_millis(16);
/// Maximum UIA child descent depth when drilling down from a top-level HWND.
const UIA_MAX_DESCENT_DEPTH: usize = 16;
/// Maximum children scanned per container level during cached child descent.
const UIA_MAX_CHILDREN_PER_LEVEL: i32 = 256;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CachedWindow {
    hwnd: u64,
    pid: u32,
    bounds: PhysicalRect,
}

type Hierarchy = Arc<[PhysicalRect]>;
type NotifyTarget = (isize, u32);

struct UiaRequest {
    seq: u64,
    pt: PhysicalPoint,
    win: CachedWindow,
    excluded: Arc<HashSet<u64>>,
    notify: Option<NotifyTarget>,
}

#[derive(Default)]
struct UiaPendingState {
    shutdown: bool,
    pending: Option<UiaRequest>,
    last_key: Option<(PhysicalPoint, CachedWindow)>,
    completed_seq: u64,
    latest: Option<Hierarchy>,
}

#[derive(Default)]
struct UiaQueue {
    state: Mutex<UiaPendingState>,
    wake: Condvar,
    // Writes are serialized with submission and publication. The worker can
    // cheaply check for cancellation between provider calls without the lock.
    latest_seq: AtomicU64,
}

impl UiaQueue {
    fn submit(
        &self,
        pt: PhysicalPoint,
        win: CachedWindow,
        excluded: &Arc<HashSet<u64>>,
        notify: Option<NotifyTarget>,
        wait: Option<Duration>,
    ) -> Option<Hierarchy> {
        let mut st = self.state.lock();
        if st.shutdown {
            return None;
        }
        let key = (pt, win);
        if wait.is_none() && st.last_key == Some(key) {
            return st.latest.clone();
        }
        let seq = self.latest_seq.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        st.last_key = Some(key);
        st.latest = None;
        st.pending = Some(UiaRequest {
            seq,
            pt,
            win,
            excluded: Arc::clone(excluded),
            notify,
        });
        // Wake both the consumer and any superseded blocking callers.
        self.wake.notify_all();
        // Hover returns immediately. Only an explicit blocking request waits,
        // and only its own completion can satisfy that wait.
        let timeout = wait?;
        let started = Instant::now();
        while !st.shutdown && self.is_current(seq) {
            if st.completed_seq == seq {
                return st.latest.clone();
            }
            let remaining = timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                // A late completion must not populate the next hover at this point.
                self.cancel_locked(&mut st);
                break;
            }
            self.wake.wait_for(&mut st, remaining);
        }
        None
    }

    fn invalidate(&self, shutdown: bool) {
        let mut st = self.state.lock();
        if shutdown || st.last_key.is_some() {
            st.shutdown |= shutdown;
            self.cancel_locked(&mut st);
        }
    }

    fn cancel_locked(&self, st: &mut UiaPendingState) {
        self.latest_seq.fetch_add(1, Ordering::AcqRel);
        st.pending = None;
        st.last_key = None;
        st.latest = None;
        self.wake.notify_all();
    }

    fn next_request(&self) -> Option<UiaRequest> {
        let mut st = self.state.lock();
        while !st.shutdown && st.pending.is_none() {
            self.wake.wait(&mut st);
        }
        st.pending.take()
    }

    fn is_current(&self, seq: u64) -> bool {
        self.latest_seq.load(Ordering::Acquire) == seq
    }

    fn complete(&self, req: &UiaRequest, hierarchy: Option<Hierarchy>) {
        let mut st = self.state.lock();
        if st.shutdown || !self.is_current(req.seq) {
            return;
        }
        st.completed_seq = req.seq;
        st.latest = hierarchy;
        // Serialize the asynchronous post with invalidation so clearing the
        // target cannot race a late post to a destroyed/reused overlay HWND.
        if let (Some(_), Some((hwnd, msg))) = (&st.latest, req.notify) {
            let target = HWND(hwnd as *mut c_void);
            if unsafe { IsWindow(Some(target)).as_bool() } {
                let _ = unsafe {
                    PostMessageW(Some(target), msg, WPARAM(req.seq as usize), LPARAM(0))
                };
            }
        }
        self.wake.notify_all();
    }
}

// A provider (or COM teardown) can outlive its detector even with UIA2 timeouts.
// Allow one replacement while a previous thread drains, including across detector
// recreation. The thread owns its slot through CoUninitialize, even on early exit.
const MAX_UIA_WORKERS: usize = 2;
static UIA_WORKERS: AtomicUsize = AtomicUsize::new(0);

struct WorkerSlot<'a>(&'a AtomicUsize);

impl<'a> WorkerSlot<'a> {
    fn acquire(count: &'a AtomicUsize) -> Option<Self> {
        count
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < MAX_UIA_WORKERS).then_some(n + 1)
            })
            .ok()
            .map(|_| Self(count))
    }
}

impl Drop for WorkerSlot<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

struct UiaWorker {
    queue: Arc<UiaQueue>,
}

impl UiaWorker {
    fn spawn() -> Option<Self> {
        let slot = WorkerSlot::acquire(&UIA_WORKERS)?;
        let queue = Arc::new(UiaQueue::default());
        let worker_queue = Arc::clone(&queue);
        // Detach deliberately: the UI thread must never join a provider call.
        thread::Builder::new()
            .name("swiftpin-uia-mta".into())
            .spawn(move || {
                let _slot = slot;
                if let Err(err) = uia_mta_worker_loop(&worker_queue) {
                    worker_queue.invalidate(true);
                    tracing::warn!(%err, "failed to initialize MTA IUIAutomation worker");
                }
            })
            .ok()?;
        Some(Self { queue })
    }
}

impl Drop for UiaWorker {
    fn drop(&mut self) {
        self.queue.invalidate(true);
    }
}

struct UiaContext {
    uia: IUIAutomation,
    child_cache: IUIAutomationCacheRequest,
}

// Serialize UIAutomationCore initialization across overlapping workers.
static UIA_INIT_LOCK: Mutex<()> = Mutex::new(());

impl UiaContext {
    fn init() -> windows::core::Result<Self> {
        let attempt = || {
            let _init_guard = UIA_INIT_LOCK.lock();
            Self::init_once()
        };
        let mut result = attempt();
        for _ in 0..2 {
            if result.is_ok() {
                break;
            }
            thread::sleep(Duration::from_millis(15));
            result = attempt();
        }
        result
    }

    fn init_once() -> windows::core::Result<Self> {
        let uia: IUIAutomation = unsafe {
            CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
                .or_else(|_| CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER))?
        };
        // Older clients may lack UIA2 or reject either setting independently.
        // Keep handle-based detection available with the native defaults.
        if let Ok(uia2) = uia.cast::<IUIAutomation2>() {
            unsafe {
                let _ = uia2.SetConnectionTimeout(UIA_CONNECTION_TIMEOUT_MS);
                let _ = uia2.SetTransactionTimeout(UIA_TRANSACTION_TIMEOUT_MS);
            }
        }
        let control_cond = unsafe { uia.ControlViewCondition()? };
        let child_cache = unsafe { uia.CreateCacheRequest()? };
        unsafe {
            child_cache.AddProperty(UIA_BoundingRectanglePropertyId)?;
            child_cache.AddProperty(UIA_NativeWindowHandlePropertyId)?;
            child_cache.AddProperty(UIA_ProcessIdPropertyId)?;
            child_cache.SetTreeScope(TreeScope(TreeScope_Element.0 | TreeScope_Children.0))?;
            child_cache.SetTreeFilter(&control_cond)?;
        }
        Ok(Self { uia, child_cache })
    }
}

struct ComGuard;

impl Drop for ComGuard {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

fn uia_mta_worker_loop(queue: &UiaQueue) -> windows::core::Result<()> {
    if queue.state.lock().shutdown {
        return Ok(());
    }
    let _dpi_guard = DpiAwarenessGuard::per_monitor_v2();
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
    // Declared before the interfaces so they are released before CoUninitialize.
    let _com = ComGuard;
    let ctx = UiaContext::init()?;
    while let Some(req) = queue.next_request() {
        let hierarchy = query_uia_from_handle_cached(&ctx, &req, queue);
        queue.complete(&req, hierarchy);
    }
    Ok(())
}

#[inline]
fn valid_uia_rect(r: windows::Win32::Foundation::RECT) -> Option<PhysicalRect> {
    let pr = PhysicalRect::from_ltrb(r.left, r.top, r.right, r.bottom);
    if !pr.is_empty() && pr.width < 32_768 && pr.height < 32_768 {
        Some(pr)
    } else {
        None
    }
}

// A point lookup can re-enter the overlay even when the underlying HWND
// disappears mid-query. Never leave the selected window's cached subtree.
fn query_uia_from_handle_cached(
    ctx: &UiaContext,
    req: &UiaRequest,
    queue: &UiaQueue,
) -> Option<Hierarchy> {
    let started = Instant::now();
    if !queue.is_current(req.seq) {
        return None;
    }
    let top_hwnd = req.win.current_target(&req.excluded)?;
    if !queue.is_current(req.seq) || started.elapsed() >= UIA_DRILLDOWN_BUDGET {
        return None;
    }
    let mut current = unsafe {
        ctx.uia
            .ElementFromHandleBuildCache(top_hwnd, &ctx.child_cache)
    }
    .ok()?;

    let mut top_down = Vec::with_capacity(12);
    top_down.push(req.win.bounds);
    let mut current_area = req.win.bounds.size().area();

    for depth in 0..UIA_MAX_DESCENT_DEPTH {
        if !queue.is_current(req.seq) || !allowed_element(&current, &req.excluded) {
            return None;
        }
        if started.elapsed() >= UIA_DRILLDOWN_BUDGET {
            break;
        }

        let Ok(children) = (unsafe { current.GetCachedChildren() }) else {
            break;
        };
        let len = unsafe { children.Length() }.unwrap_or(0).min(UIA_MAX_CHILDREN_PER_LEVEL);
        let mut best_child: Option<(IUIAutomationElement, PhysicalRect, u64)> = None;
        for i in 0..len {
            if !queue.is_current(req.seq) {
                return None;
            }
            if started.elapsed() >= UIA_DRILLDOWN_BUDGET {
                break;
            }
            let Ok(child) = (unsafe { children.GetElement(i) }) else {
                continue;
            };
            let Ok(rect) = (unsafe { child.CachedBoundingRectangle() }) else {
                continue;
            };
            let Some(pr) = valid_uia_rect(rect).and_then(|r| r.intersection(req.win.bounds)) else {
                continue;
            };
            if !pr.contains(req.pt) || !allowed_element(&child, &req.excluded) {
                continue;
            }
            let area = pr.size().area();
            // Prefer the tightest child element containing the cursor.
            if best_child.as_ref().is_none_or(|(_, _, ba)| area < *ba) {
                best_child = Some((child, pr, area));
            }
        }

        let Some((next_elem, next_rect, next_area)) = best_child else {
            break;
        };

        if top_down.last().copied() != Some(next_rect) {
            top_down.push(next_rect);
        }
        let made_progress = next_area < current_area || top_down.len() <= 2;
        current_area = next_area;

        if !made_progress
            || depth + 1 == UIA_MAX_DESCENT_DEPTH
            || started.elapsed() >= UIA_DRILLDOWN_BUDGET
        {
            break;
        }
        if !queue.is_current(req.seq) {
            return None;
        }
        match unsafe { next_elem.BuildUpdatedCache(&ctx.child_cache) } {
            Ok(refreshed) => current = refreshed,
            Err(_) => break,
        }
    }

    if !queue.is_current(req.seq) || req.win.current_target(&req.excluded).is_none() {
        return None;
    }
    // Wheel navigation expects deepest first and the snapshot window last.
    top_down.reverse();
    Some(top_down.into())
}

fn allowed_element(element: &IUIAutomationElement, excluded: &HashSet<u64>) -> bool {
    if unsafe { element.CachedProcessId() }.is_ok_and(|pid| pid as u32 == std::process::id()) {
        return false;
    }
    // Virtual controls commonly have no native handle.
    match unsafe { element.CachedNativeWindowHandle() } {
        Ok(hwnd) if !hwnd.0.is_null() => {
            !excluded.contains(&(hwnd.0 as usize as u64)) && external_window_pid(hwnd).is_some()
        }
        _ => true,
    }
}

// ============================================================================
// Layer-1 Fast Z-Order Top-Level Window Cache (< 0.8 ms snapshot, < 0.005 ms hit)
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

/// On-demand metadata helper returning `(window_title, process_name)` for a given HWND.
/// Intentionally NOT called during `refresh_window_cache()` or `detect_at()` so hover stays `< 0.005 ms`.
pub fn query_window_metadata(hwnd_raw: u64) -> (String, String) {
    if hwnd_raw == 0 {
        return (String::new(), String::new());
    }
    let hwnd = HWND(hwnd_raw as *mut c_void);
    (query_window_title(hwnd), query_process_name(hwnd))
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

fn is_external_pid(pid: u32) -> bool {
    pid != 0 && pid != std::process::id()
}

fn external_window_pid(hwnd: HWND) -> Option<u32> {
    let mut pid = 0;
    let tid = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    (tid != 0 && is_external_pid(pid)).then_some(pid)
}

fn is_desktop_or_helper(class: &str) -> bool {
    matches!(
        class,
        "" | "#32769"
            | "WorkerW"
            | "Progman"
            | "EdgeUiInputTopWndClass"
            | "DummyDwmListenerWindow"
            | "Windows.UI.Core.CoreWindow"
            | "ApplicationFrameInputSinkWindow"
    )
}

impl CachedWindow {
    // Snapshot entries can disappear or be recycled before the worker gets to
    // them. Keep these native checks off the UI thread's per-move path.
    fn current_target(&self, excluded: &HashSet<u64>) -> Option<HWND> {
        let hwnd = HWND(self.hwnd as *mut c_void);
        if self.hwnd == 0
            || !is_external_pid(self.pid)
            || excluded.contains(&self.hwnd)
            || external_window_pid(hwnd) != Some(self.pid)
            || hwnd == unsafe { GetDesktopWindow() }
            || hwnd == unsafe { GetShellWindow() }
            || !unsafe { IsWindowVisible(hwnd).as_bool() }
            || unsafe { IsIconic(hwnd).as_bool() }
            || is_window_cloaked(hwnd)
            || get_window_dwm_bounds(hwnd) != Some(self.bounds)
        {
            return None;
        }
        Some(hwnd)
    }
}

struct EnumCtx<'a> {
    out: &'a mut Vec<CachedWindow>,
    excluded: &'a HashSet<u64>,
    desktop: HWND,
    shell: HWND,
}

unsafe extern "system" fn enum_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = unsafe { &mut *(lparam.0 as *mut EnumCtx<'_>) };
    let hwnd_u64 = hwnd.0 as usize as u64;

    if hwnd_u64 == 0 || hwnd == ctx.desktop || hwnd == ctx.shell || ctx.excluded.contains(&hwnd_u64) {
        return BOOL(1);
    }
    // Reject our own windows before any operation that could dispatch to them.
    let Some(pid) = external_window_pid(hwnd) else {
        return BOOL(1);
    };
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

    // Shell helpers can have titles. Classify without asking a window for text.
    if is_desktop_or_helper(&query_window_class(hwnd)) {
        return BOOL(1);
    }

    ctx.out.push(CachedWindow {
        hwnd: hwnd_u64,
        pid,
        bounds,
    });

    BOOL(1)
}

fn snapshot_top_level_windows(excluded: &HashSet<u64>) -> Arc<[CachedWindow]> {
    let _dpi = DpiAwarenessGuard::per_monitor_v2();
    let mut out = Vec::with_capacity(64);
    let mut ctx = EnumCtx {
        out: &mut out,
        excluded,
        desktop: unsafe { GetDesktopWindow() },
        shell: unsafe { GetShellWindow() },
    };
    let _ = unsafe {
        EnumWindows(
            Some(enum_window_proc),
            LPARAM((&mut ctx as *mut EnumCtx<'_>) as isize),
        )
    };
    Arc::from(out)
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

/// Z-order window snapshot with optional asynchronous MTA UI Automation refinement.
pub struct UiElementDetector {
    mode: UiDetectionMode,
    padding: i16,
    excluded_hwnds: Arc<HashSet<u64>>,
    notify: Option<NotifyTarget>,
    windows: RwLock<Option<Arc<[CachedWindow]>>>,
    uia_worker: RwLock<Option<UiaWorker>>,
}

impl UiElementDetector {
    /// Construct a dormant detector with ZERO spawned threads or COM/UIA objects.
    /// `padding` is clamped to PixPin's valid range (`-50..=999`).
    pub fn new(mode: UiDetectionMode, padding: i16) -> Self {
        Self {
            mode,
            padding: padding.clamp(MIN_ELEMENT_PADDING, MAX_ELEMENT_PADDING),
            excluded_hwnds: Arc::new(HashSet::new()),
            notify: None,
            windows: RwLock::new(None),
            uia_worker: RwLock::new(None),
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

    /// Exclude overlay HWNDs from both the window snapshot and UIA descent.
    pub fn set_excluded_hwnds(&mut self, hwnds: Vec<isize>) {
        self.invalidate_uia();
        let new_set: HashSet<u64> = hwnds
            .into_iter()
            .filter(|&h| h != 0)
            .map(|h| h as usize as u64)
            .collect();
        self.excluded_hwnds = Arc::new(new_set);
        let Some(existing) = self.windows.get_mut() else {
            return;
        };
        if existing.iter().any(|w| self.excluded_hwnds.contains(&w.hwnd)) {
            *existing = existing
                .iter()
                .copied()
                .filter(|w| !self.excluded_hwnds.contains(&w.hwnd))
                .collect();
        }
    }

    /// Return the currently excluded HWND list.
    pub fn excluded_hwnds(&self) -> Vec<isize> {
        self.excluded_hwnds
            .iter()
            .map(|&h| h as usize as isize)
            .collect()
    }

    /// Register a target for `PostMessageW(hwnd, msg_id, WPARAM(seq), LPARAM(0))`.
    pub fn set_notify_hwnd(&mut self, hwnd: isize, msg_id: u32) {
        self.invalidate_uia();
        self.notify = (hwnd != 0 && msg_id != 0).then_some((hwnd, msg_id));
    }

    /// Cancel outstanding refinement before destroying the overlay HWND.
    pub fn clear_notify_hwnd(&mut self) {
        self.invalidate_uia();
        self.notify = None;
    }

    fn invalidate_uia(&self) {
        if let Some(worker) = self.uia_worker.read().as_ref() {
            worker.queue.invalidate(false);
        }
    }

    /// Returns whether this detector has an active MTA worker.
    pub fn is_uia_worker_active(&self) -> bool {
        self.uia_worker
            .read()
            .as_ref()
            .is_some_and(|worker| !worker.queue.state.lock().shutdown)
    }

    /// Returns the number of cached visible top-level windows currently held.
    pub fn cached_window_count(&self) -> usize {
        self.windows
            .read()
            .as_ref()
            .map(|v| v.len())
            .unwrap_or(0)
    }

    /// Refresh the snapshot before creating the fullscreen overlay windows.
    pub fn refresh_window_cache(&mut self) {
        self.invalidate_uia();
        // Retry an unavailable COM/UIA client at the next snapshot, not every move.
        if !self.is_uia_worker_active() {
            self.uia_worker.get_mut().take();
        }
        *self.windows.get_mut() = Some(snapshot_top_level_windows(&self.excluded_hwnds));
    }

    #[inline]
    fn ensure_window_at(&self, pt: PhysicalPoint) -> Option<CachedWindow> {
        let windows = self.windows.read();
        if let Some(list) = windows.as_ref() {
            return list.iter().find(|w| w.bounds.contains(pt)).copied();
        }
        drop(windows);
        // Lazy populate if `refresh_window_cache` wasn't called yet.
        let list = snapshot_top_level_windows(&self.excluded_hwnds);
        let mut windows = self.windows.write();
        windows
            .get_or_insert(list)
            .iter()
            .find(|w| w.bounds.contains(pt))
            .copied()
    }

    fn worker_queue(&self) -> Option<Arc<UiaQueue>> {
        if let Some(worker) = self.uia_worker.read().as_ref() {
            return Some(Arc::clone(&worker.queue));
        }
        let mut guard = self.uia_worker.write();
        if guard.is_none() {
            *guard = UiaWorker::spawn();
        }
        Some(Arc::clone(&guard.as_ref()?.queue))
    }

    /// Return the current element or the snapshot window without waiting for UIA.
    pub fn detect_at(&self, pt: PhysicalPoint) -> Option<ElementHit> {
        self.detect(pt, None)
    }

    /// Request fresh refinement, falling back to the window on timeout or cancellation.
    pub fn detect_at_blocking(&self, pt: PhysicalPoint, timeout: Duration) -> Option<ElementHit> {
        self.detect(pt, Some(timeout))
    }

    fn detect(&self, pt: PhysicalPoint, wait: Option<Duration>) -> Option<ElementHit> {
        if self.mode == UiDetectionMode::Disabled {
            return None;
        }
        let Some(win) = self.ensure_window_at(pt) else {
            // A desktop miss also supersedes any in-flight window request.
            self.invalidate_uia();
            return None;
        };

        let refinement = if self.mode == UiDetectionMode::DetectElements {
            self.worker_queue().and_then(|queue| {
                queue.submit(pt, win, &self.excluded_hwnds, self.notify, wait)
            })
        } else {
            None
        };
        let hierarchy: Vec<_> = refinement
            .as_deref()
            .unwrap_or(std::slice::from_ref(&win.bounds))
            .iter()
            .map(|&r| apply_padding(r, self.padding))
            .collect();
        Some(ElementHit {
            hwnd: win.hwnd,
            bounds: hierarchy[0],
            window_title: String::new(),
            process_name: String::new(),
            hierarchy,
        })
    }

    /// Leaving element mode cancels pending work and signals the worker to exit.
    pub fn set_mode(&mut self, mode: UiDetectionMode) {
        self.mode = mode;
        if mode != UiDetectionMode::DetectElements {
            self.uia_worker.get_mut().take();
        }
    }

    /// Release the snapshot and signal shutdown without waiting for COM teardown.
    pub fn shutdown(&mut self) {
        self.uia_worker.get_mut().take();
        self.notify = None;
        *self.windows.get_mut() = None;
    }
}

impl Drop for UiElementDetector {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: CachedWindow = CachedWindow {
        hwnd: 42,
        pid: u32::MAX,
        bounds: PhysicalRect::new(-200, 0, 200, 100),
    };
    const POINT: PhysicalPoint = PhysicalPoint::new(-50, 20);
    const CHILD: PhysicalRect = PhysicalRect::new(-60, 10, 11, 20);

    // Drive the worker queue by hand. No live windows, UIA providers or hooks.
    fn detector_with_queue() -> (UiElementDetector, Arc<UiaQueue>) {
        let mut detector = UiElementDetector::new(UiDetectionMode::DetectElements, 0);
        *detector.windows.get_mut() = Some(Arc::from([WINDOW]));
        let queue = Arc::new(UiaQueue::default());
        *detector.uia_worker.get_mut() = Some(UiaWorker {
            queue: Arc::clone(&queue),
        });
        (detector, queue)
    }

    fn take_request(queue: &UiaQueue) -> UiaRequest {
        queue.state.lock().pending.take().expect("pending hover")
    }

    #[test]
    fn desktop_and_excluded_windows_do_not_start_uia() {
        let mut detector = UiElementDetector::new(UiDetectionMode::DetectElements, 0);
        *detector.windows.get_mut() = Some(Arc::from([WINDOW]));
        assert!(detector.detect_at(PhysicalPoint::new(0, 20)).is_none());
        detector.set_excluded_hwnds(vec![0, WINDOW.hwnd as isize]);
        assert!(detector.detect_at(POINT).is_none());
        assert!(detector.detect_at_blocking(POINT, Duration::ZERO).is_none());
        assert!(!detector.is_uia_worker_active());
        assert_eq!(detector.cached_window_count(), 0);
    }

    #[test]
    fn snapshot_rejects_shell_helpers_and_own_process() {
        for class in ["", "#32769", "Progman", "WorkerW", "DummyDwmListenerWindow"] {
            assert!(is_desktop_or_helper(class));
        }
        assert!(!is_desktop_or_helper("ApplicationFrameWindow"));
        assert!(!is_external_pid(0));
        assert!(!is_external_pid(std::process::id()));
        assert!(is_external_pid(WINDOW.pid));
        assert!(WINDOW.current_target(&HashSet::from([WINDOW.hwnd])).is_none());
        let invalid = CachedWindow { hwnd: 0, ..WINDOW };
        assert!(invalid.current_target(&HashSet::new()).is_none());
    }

    #[test]
    fn hover_deduplicates_exact_hits_and_preserves_padded_hierarchy() {
        let (mut detector, queue) = detector_with_queue();
        assert_eq!(detector.detect_at(POINT).unwrap().bounds, WINDOW.bounds);
        let req = take_request(&queue);
        detector.detect_at(POINT);
        assert!(queue.state.lock().pending.is_none());
        queue.complete(&req, Some(Arc::from([CHILD, WINDOW.bounds])));
        detector.set_padding(3);
        let hit = detector.detect_at(POINT).unwrap();
        assert_eq!(hit.hwnd, WINDOW.hwnd);
        assert_eq!(hit.bounds, CHILD.inflate(3));
        assert_eq!(hit.hierarchy, [CHILD.inflate(3), WINDOW.bounds.inflate(3)]);
        // Moving even one pixel can cross a control boundary.
        let next = detector.detect_at(POINT.offset(1, 0)).unwrap();
        assert_eq!(next.hierarchy, [WINDOW.bounds.inflate(3)]);
    }

    #[test]
    fn only_latest_request_can_publish_even_after_returning_to_same_point() {
        let (detector, queue) = detector_with_queue();
        detector.detect_at(POINT);
        let old = take_request(&queue);
        detector.detect_at(POINT.offset(10, 0));
        detector.detect_at(POINT);
        let current = take_request(&queue);
        assert_eq!(current.pt, POINT);
        assert_ne!(old.seq, current.seq);
        queue.complete(&current, Some(Arc::from([CHILD, WINDOW.bounds])));
        queue.complete(&old, Some(Arc::from([WINDOW.bounds])));
        assert_eq!(detector.detect_at(POINT).unwrap().bounds, CHILD);
    }

    #[test]
    fn blocking_timeout_retires_the_request_and_allows_same_point_retry() {
        let (detector, queue) = detector_with_queue();
        detector.detect_at(POINT);
        let cached = take_request(&queue);
        queue.complete(&cached, Some(Arc::from([CHILD, WINDOW.bounds])));
        let hit = detector.detect_at_blocking(POINT, Duration::ZERO).unwrap();
        assert_eq!(hit.bounds, WINDOW.bounds);
        assert!(queue.state.lock().pending.is_none());
        assert_eq!(detector.detect_at(POINT).unwrap().bounds, WINDOW.bounds);
        let failed = take_request(&queue);
        queue.complete(&failed, None);
        assert_eq!(detector.detect_at(POINT).unwrap().bounds, WINDOW.bounds);
    }

    #[test]
    fn blocking_wait_accepts_its_own_refinement() {
        let (detector, queue) = detector_with_queue();
        thread::scope(|scope| {
            let waiter = scope.spawn(|| {
                detector.detect_at_blocking(POINT, Duration::from_secs(2))
            });
            let req = queue.next_request().unwrap();
            queue.complete(&req, Some(Arc::from([CHILD, WINDOW.bounds])));
            assert_eq!(waiter.join().unwrap().unwrap().bounds, CHILD);
        });
    }

    #[test]
    fn desktop_miss_and_overlay_changes_cancel_in_flight_work() {
        let (mut detector, queue) = detector_with_queue();
        detector.detect_at(POINT);
        let before_miss = take_request(&queue);
        assert!(detector.detect_at(PhysicalPoint::new(0, 0)).is_none());
        queue.complete(&before_miss, Some(Arc::from([CHILD, WINDOW.bounds])));
        assert_eq!(detector.detect_at(POINT).unwrap().bounds, WINDOW.bounds);

        let before_change = take_request(&queue);
        detector.set_excluded_hwnds(vec![123]);
        queue.complete(&before_change, Some(Arc::from([CHILD, WINDOW.bounds])));
        assert_eq!(detector.detect_at(POINT).unwrap().bounds, WINDOW.bounds);
        let next = take_request(&queue);
        assert!(next.excluded.contains(&123));
        detector.clear_notify_hwnd();
        assert!(!queue.is_current(next.seq));
        assert!(queue.state.lock().latest.is_none());
    }

    #[test]
    fn superseded_blocking_request_never_consumes_another_points_result() {
        let (detector, queue) = detector_with_queue();
        thread::scope(|scope| {
            let waiter = scope.spawn(|| {
                detector.detect_at_blocking(POINT.offset(20, 0), Duration::from_secs(2))
            });
            let first = queue.next_request().unwrap();
            detector.detect_at(POINT);
            let second = take_request(&queue);
            queue.complete(&second, Some(Arc::from([CHILD, WINDOW.bounds])));
            assert!(!queue.is_current(first.seq));
            assert_eq!(waiter.join().unwrap().unwrap().bounds, WINDOW.bounds);
            assert_eq!(detector.detect_at(POINT).unwrap().bounds, CHILD);
        });
    }

    #[test]
    fn mode_change_shutdown_and_drop_retire_in_flight_requests() {
        for action in 0..3 {
            let (mut detector, queue) = detector_with_queue();
            detector.detect_at(POINT);
            let req = take_request(&queue);
            match action {
                0 => {
                    detector.set_mode(UiDetectionMode::WindowsOnly);
                    assert!(!detector.is_uia_worker_active());
                    assert_eq!(detector.detect_at(POINT).unwrap().bounds, WINDOW.bounds);
                }
                1 => {
                    detector.shutdown();
                    assert!(!detector.is_uia_worker_active());
                    assert_eq!(detector.cached_window_count(), 0);
                }
                _ => drop(detector),
            }
            queue.complete(&req, Some(Arc::from([CHILD, WINDOW.bounds])));
            let state = queue.state.lock();
            assert!(state.shutdown);
            assert!(state.pending.is_none() && state.latest.is_none());
        }
    }

    #[test]
    fn worker_slots_are_bounded_until_background_teardown_finishes() {
        let count = AtomicUsize::new(0);
        let draining = WorkerSlot::acquire(&count).unwrap();
        let active = WorkerSlot::acquire(&count).unwrap();
        assert!(WorkerSlot::acquire(&count).is_none());
        drop(draining);
        assert!(WorkerSlot::acquire(&count).is_some());
        drop(active);
        assert_eq!(count.load(Ordering::Acquire), 0);
    }
}
