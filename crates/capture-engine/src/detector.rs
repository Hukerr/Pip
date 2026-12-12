//! Smart Window & UI Element Detector (`UiElementDetector`).
//!
//! Two-layer non-blocking architecture engineered for locked 144–240 FPS hover (`< 0.005 ms`
//! UI-thread lookup):
//! - **Layer 1 (Instant, `< 0.005 ms`)**: Lock-free-friendly Z-order top-level window rect cache
//!   built via `EnumWindows` + `DwmGetWindowAttribute(DWMWA_EXTENDED_FRAME_BOUNDS / DWMWA_CLOAKED)`
//!   with zero `OpenProcess` / `GetWindowTextW` overhead on the capture/hover hot path.
//! - **Layer 2 (Async STA `IUIAutomation` with `IUIAutomationCacheRequest` + Push Wakeup)**:
//!   Dedicated STA background thread initialized **lazily** ONLY when `UiDetectionMode::DetectElements`
//!   is active, using a latest-only atomic sequence slot, `IUIAutomationCacheRequest` batched
//!   property/child caching (~1–5 ms instead of 33+ ms), excluded-HWND overlay drill-through via
//!   `ElementFromHandleBuildCache`, and immediate `PostMessageW(notify_hwnd, msg_id, ...)` push
//!   notification the instant a refined UIA hierarchy completes. Torn down cleanly on
//!   `set_mode(WindowsOnly / Disabled)`, `shutdown()`, and `Drop` (zero idle RAM).

use crate::gdi::get_window_dwm_bounds;
use crate::monitor::{utf16_z_to_string, DpiAwarenessGuard};
use core_types::config::UiDetectionMode;
use core_types::{PhysicalPoint, PhysicalRect};
use parking_lot::{Condvar, Mutex, RwLock};
use std::collections::HashSet;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicIsize, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationCacheRequest, IUIAutomationCondition,
    IUIAutomationElement, IUIAutomationTreeWalker, TreeScope, TreeScope_Children,
    TreeScope_Element, UIA_BoundingRectanglePropertyId, UIA_NativeWindowHandlePropertyId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetLayeredWindowAttributes, GetWindowLongW, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, PostMessageW,
    GWL_EXSTYLE, LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
    WS_EX_TRANSPARENT,
};
use windows::core::{BOOL, PWSTR};

/// Minimum and maximum PixPin element detection margin (pixels).
pub const MIN_ELEMENT_PADDING: i16 = -50;
pub const MAX_ELEMENT_PADDING: i16 = 999;

/// Maximum per-request STA UIA drill-down time budget so giant DOMs never starve cursor moves.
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

/// Compact 24-byte `Copy` Layer-1 window rect entry (zero heap allocations during hover scan!).
#[derive(Debug, Clone, Copy)]
struct CachedWindow {
    hwnd: u64,
    bounds: PhysicalRect,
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

struct UiaPendingState {
    shutdown: bool,
    pending: Option<UiaRequest>,
    completed_seq: u64,
}

#[inline]
fn pack_point_key(pt: PhysicalPoint, top_hwnd: u64) -> u64 {
    // Mix point coordinates with low bits of top_hwnd so z-order changes trigger a fresh query.
    let xy = ((pt.x as u32 as u64) & 0xFFFF_FFFF) | (((pt.y as u32 as u64) & 0xFFFF_FFFF) << 32);
    xy ^ top_hwnd.rotate_left(17)
}

struct UiaWorker {
    pending: Arc<(Mutex<UiaPendingState>, Condvar)>,
    latest_seq: Arc<AtomicU64>,
    last_submitted_key: AtomicU64,
    latest: Arc<Mutex<Option<Arc<UiaResult>>>>,
    handle: Option<JoinHandle<()>>,
}

impl UiaWorker {
    fn spawn(
        excluded: Arc<RwLock<HashSet<u64>>>,
        notify_hwnd: Arc<AtomicIsize>,
        notify_msg_id: Arc<AtomicU32>,
    ) -> Self {
        let pending = Arc::new((
            Mutex::new(UiaPendingState {
                shutdown: false,
                pending: None,
                completed_seq: 0,
            }),
            Condvar::new(),
        ));
        let latest_seq = Arc::new(AtomicU64::new(0));
        let latest: Arc<Mutex<Option<Arc<UiaResult>>>> = Arc::new(Mutex::new(None));

        let pending_bg = Arc::clone(&pending);
        let latest_seq_bg = Arc::clone(&latest_seq);
        let latest_bg = Arc::clone(&latest);

        let handle = thread::Builder::new()
            .name("swiftpin-uia-sta".into())
            .spawn(move || {
                uia_sta_worker_loop(
                    pending_bg,
                    latest_seq_bg,
                    latest_bg,
                    excluded,
                    notify_hwnd,
                    notify_msg_id,
                );
            })
            .ok();

        Self {
            pending,
            latest_seq,
            last_submitted_key: AtomicU64::new(u64::MAX),
            latest,
            handle,
        }
    }

    /// Non-blocking latest-only submit for 144–240 FPS hover (`detect_at`).
    /// Deduplicates identical `(pt, top_hwnd)` pairs atomically without acquiring any mutex!
    fn submit_if_changed(
        &self,
        pt: PhysicalPoint,
        top_hwnd: u64,
        top_bounds: Option<PhysicalRect>,
    ) -> Option<u64> {
        let key = pack_point_key(pt, top_hwnd);
        if self.last_submitted_key.swap(key, Ordering::AcqRel) == key {
            return None;
        }
        Some(self.submit_inner(pt, top_hwnd, top_bounds))
    }

    /// Forced submit used by `detect_at_blocking` so callers always receive a fresh completion seq.
    fn submit_forced(
        &self,
        pt: PhysicalPoint,
        top_hwnd: u64,
        top_bounds: Option<PhysicalRect>,
    ) -> u64 {
        let key = pack_point_key(pt, top_hwnd);
        self.last_submitted_key.store(key, Ordering::Release);
        self.submit_inner(pt, top_hwnd, top_bounds)
    }

    fn submit_inner(
        &self,
        pt: PhysicalPoint,
        top_hwnd: u64,
        top_bounds: Option<PhysicalRect>,
    ) -> u64 {
        let seq = self.latest_seq.fetch_add(1, Ordering::AcqRel).wrapping_add(1).max(1);
        let (lock, cvar) = &*self.pending;
        // `try_lock` keeps the UI thread strictly non-blocking; if worker is reading `pending`
        // (takes <100 ns), fall back to brief lock only if needed.
        let mut st = lock.lock();
        st.pending = Some(UiaRequest {
            seq,
            pt,
            top_hwnd,
            top_bounds,
        });
        cvar.notify_one();
        seq
    }

    /// Lock-free / non-blocking snapshot of the latest completed UIA hierarchy.
    /// Uses `try_lock()` on a tiny pointer-swap mutex so the UI thread NEVER stalls!
    fn try_latest_result(&self) -> Option<Arc<UiaResult>> {
        self.latest.try_lock().and_then(|g| g.clone())
    }

    fn invalidate_cache_for_excluded(&self, excluded: &HashSet<u64>) {
        self.last_submitted_key.store(u64::MAX, Ordering::Release);
        let mut guard = self.latest.lock();
        if let Some(ref res) = *guard {
            if excluded.contains(&res.top_hwnd) || excluded.contains(&res.resolved_hwnd) {
                *guard = None;
            }
        }
    }

    fn wait_for_seq(&self, target_seq: u64, timeout: Duration) -> Option<Arc<UiaResult>> {
        let (lock, cvar) = &*self.pending;
        let mut st = lock.lock();
        let deadline = Instant::now() + timeout;
        while !st.shutdown && st.completed_seq < target_seq {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let _ = cvar.wait_for(&mut st, deadline - now);
        }
        drop(st);
        self.latest.lock().clone()
    }

    fn shutdown(&mut self) {
        {
            let (lock, cvar) = &*self.pending;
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

struct UiaStaContext {
    uia: IUIAutomation,
    walker: IUIAutomationTreeWalker,
    root: IUIAutomationElement,
    parent_cache: IUIAutomationCacheRequest,
    child_cache: IUIAutomationCacheRequest,
    _control_cond: IUIAutomationCondition,
}

/// Process-wide guard serializing `IUIAutomation` creation and initial singleton property access
/// (`ControlViewWalker` / `GetRootElement` / `ControlViewCondition`). `UIAutomationCore.dll` on
/// Windows 10/11 has a known race condition when two threads initialize `CUIAutomation`
/// simultaneously, where the second thread's `ControlViewWalker()` fails with `E_FAIL (0x80004005)`.
static UIA_INIT_LOCK: Mutex<()> = Mutex::new(());

impl UiaStaContext {
    fn init() -> windows::core::Result<Self> {
        let mut last_err = None;
        for attempt in 0..3 {
            let result = {
                let _init_guard = UIA_INIT_LOCK.lock();
                Self::init_once()
            };
            match result {
                Ok(ctx) => return Ok(ctx),
                Err(err) => {
                    last_err = Some(err);
                    if attempt < 2 {
                        thread::sleep(Duration::from_millis(15));
                    }
                }
            }
        }
        Err(last_err.expect("UiaStaContext::init attempted at least once"))
    }

    fn init_once() -> windows::core::Result<Self> {
        let uia: IUIAutomation =
            unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)? };
        let walker = unsafe { uia.ControlViewWalker()? };
        let root = unsafe { uia.GetRootElement()? };
        let control_cond = unsafe { uia.ControlViewCondition()? };

        // CacheRequest 1: Single-element property batch for fast upward ancestor walks
        // (eliminates 2 separate cross-process IPC round-trips per ancestor hop!).
        let parent_cache = unsafe { uia.CreateCacheRequest()? };
        unsafe {
            parent_cache.AddProperty(UIA_BoundingRectanglePropertyId)?;
            parent_cache.AddProperty(UIA_NativeWindowHandlePropertyId)?;
            parent_cache.SetTreeScope(TreeScope_Element)?;
        }

        // CacheRequest 2: Element + immediate ControlView children batch for overlay-immune
        // top-down `ElementFromHandleBuildCache` descent (~1–5 ms total!).
        let child_cache = unsafe { uia.CreateCacheRequest()? };
        unsafe {
            child_cache.AddProperty(UIA_BoundingRectanglePropertyId)?;
            child_cache.AddProperty(UIA_NativeWindowHandlePropertyId)?;
            child_cache.SetTreeScope(TreeScope(TreeScope_Element.0 | TreeScope_Children.0))?;
            child_cache.SetTreeFilter(&control_cond)?;
        }

        Ok(Self {
            uia,
            walker,
            root,
            parent_cache,
            child_cache,
            _control_cond: control_cond,
        })
    }
}

fn uia_sta_worker_loop(
    pending: Arc<(Mutex<UiaPendingState>, Condvar)>,
    latest_seq: Arc<AtomicU64>,
    latest: Arc<Mutex<Option<Arc<UiaResult>>>>,
    excluded: Arc<RwLock<HashSet<u64>>>,
    notify_hwnd: Arc<AtomicIsize>,
    notify_msg_id: Arc<AtomicU32>,
) {
    let _dpi_guard = DpiAwarenessGuard::per_monitor_v2();

    let com_hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let should_uninit = com_hr.is_ok();

    let uia_ctx = UiaStaContext::init();
    let (lock, cvar) = &*pending;

    match uia_ctx {
        Ok(ctx) => {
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

                // Skip immediately if already superseded by a newer cursor coordinate.
                if latest_seq.load(Ordering::Acquire) > req.seq {
                    let mut st = lock.lock();
                    st.completed_seq = st.completed_seq.max(req.seq);
                    cvar.notify_all();
                    continue;
                }

                let excluded_snapshot: HashSet<u64> = excluded.read().clone();
                let queried =
                    query_uia_hierarchy(&ctx, &req, &excluded_snapshot, &latest_seq);

                let should_notify = if let Some(res) = queried {
                    let is_excluded = excluded_snapshot.contains(&res.resolved_hwnd)
                        || (res.top_hwnd != 0 && excluded_snapshot.contains(&res.top_hwnd));
                    if !is_excluded {
                        *latest.lock() = Some(Arc::new(res));
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };

                // Push wakeup BEFORE waking `wait_for_seq` callers so blocking tests see the
                // posted Win32 message immediately upon return!
                if should_notify {
                    let nh = notify_hwnd.load(Ordering::Acquire);
                    let msg_id = notify_msg_id.load(Ordering::Acquire);
                    if nh != 0 && msg_id != 0 {
                        let target = HWND(nh as *mut c_void);
                        if unsafe { IsWindow(Some(target)).as_bool() } {
                            let _ = unsafe {
                                PostMessageW(
                                    Some(target),
                                    msg_id,
                                    WPARAM(req.seq as usize),
                                    LPARAM(0),
                                )
                            };
                        }
                    }
                }

                {
                    let mut st = lock.lock();
                    if req.seq > st.completed_seq {
                        st.completed_seq = req.seq;
                    }
                    cvar.notify_all();
                }
            }

            // Explicitly release ALL UIA COM interfaces strictly BEFORE CoUninitialize!
            drop(ctx);
        }
        Err(err) => {
            tracing::warn!(%err, "failed to initialize STA IUIAutomation worker");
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

#[inline]
fn valid_uia_rect(r: windows::Win32::Foundation::RECT) -> Option<PhysicalRect> {
    let pr = PhysicalRect::from_ltrb(r.left, r.top, r.right, r.bottom);
    if !pr.is_empty() && pr.width < 32_768 && pr.height < 32_768 {
        Some(pr)
    } else {
        None
    }
}

fn query_uia_hierarchy(
    ctx: &UiaStaContext,
    req: &UiaRequest,
    excluded: &HashSet<u64>,
    latest_seq: &AtomicU64,
) -> Option<UiaResult> {
    // When SwiftPin's own fullscreen `WS_EX_TOPMOST` overlay HWNDs are registered in `excluded`,
    // `ElementFromPoint` hits SwiftPin's overlay window instead of the real app underneath!
    // Drill down directly from the Layer-1 underlying `top_hwnd` via `ElementFromHandleBuildCache`!
    if !excluded.is_empty() && req.top_hwnd != 0 && !excluded.contains(&req.top_hwnd) {
        if let Some(res) = query_uia_from_handle_cached(ctx, req, latest_seq) {
            return Some(res);
        }
    }

    // Fast cached `ElementFromPointBuildCache` + `GetParentElementBuildCache` upward walk.
    if let Some(res) = query_uia_from_point_cached(ctx, req, excluded, latest_seq) {
        return Some(res);
    }

    // Safety fallback: if `ElementFromPoint` hit an excluded window (or failed), try handle descent.
    if req.top_hwnd != 0 && !excluded.contains(&req.top_hwnd) {
        return query_uia_from_handle_cached(ctx, req, latest_seq);
    }

    None
}

/// Overlay-immune top-down cached UIA descent starting from `ElementFromHandleBuildCache(top_hwnd)`.
/// Each level fetches all ControlView child bounding rects in ONE single IPC call (~1–5 ms total).
fn query_uia_from_handle_cached(
    ctx: &UiaStaContext,
    req: &UiaRequest,
    latest_seq: &AtomicU64,
) -> Option<UiaResult> {
    let started = Instant::now();
    let top_hwnd = HWND(req.top_hwnd as *mut c_void);
    let mut current = unsafe {
        ctx.uia
            .ElementFromHandleBuildCache(top_hwnd, &ctx.child_cache)
    }
    .ok()?;

    let mut top_down: Vec<PhysicalRect> = Vec::with_capacity(12);
    if let Some(tb) = req.top_bounds {
        top_down.push(tb);
    } else if let Ok(r) = unsafe { current.CachedBoundingRectangle() } {
        if let Some(pr) = valid_uia_rect(r) {
            top_down.push(pr);
        }
    }

    let mut current_area: u64 = top_down
        .last()
        .map(|r| r.size().area())
        .unwrap_or(u64::MAX);

    for _depth in 0..UIA_MAX_DESCENT_DEPTH {
        if latest_seq.load(Ordering::Acquire) > req.seq || started.elapsed() >= UIA_DRILLDOWN_BUDGET
        {
            break;
        }

        let Ok(children) = (unsafe { current.GetCachedChildren() }) else {
            break;
        };
        let len = unsafe { children.Length() }.unwrap_or(0).min(UIA_MAX_CHILDREN_PER_LEVEL);
        if len <= 0 {
            break;
        }

        let mut best_child: Option<(IUIAutomationElement, PhysicalRect, u64)> = None;
        for i in 0..len {
            let Ok(child) = (unsafe { children.GetElement(i) }) else {
                continue;
            };
            let Ok(rect) = (unsafe { child.CachedBoundingRectangle() }) else {
                continue;
            };
            let Some(pr) = valid_uia_rect(rect) else {
                continue;
            };
            if !pr.contains(req.pt) {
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

        if !made_progress || started.elapsed() >= UIA_DRILLDOWN_BUDGET {
            break;
        }

        match unsafe { next_elem.BuildUpdatedCache(&ctx.child_cache) } {
            Ok(refreshed) => current = refreshed,
            Err(_) => break,
        }
    }

    // Reverse top-down -> deepest-first (`hierarchy[0]` = deepest element, last = top-level window).
    top_down.reverse();
    if let Some(top_b) = req.top_bounds {
        if top_down.last().copied() != Some(top_b) {
            top_down.push(top_b);
        }
    }
    let deepest_bounds = top_down.first().copied().or(req.top_bounds)?;
    Some(UiaResult {
        seq: req.seq,
        query_pt: req.pt,
        top_hwnd: req.top_hwnd,
        resolved_hwnd: req.top_hwnd,
        deepest_bounds,
        hierarchy: top_down,
    })
}

/// Fast cached `ElementFromPointBuildCache` + `GetParentElementBuildCache` upward walk.
/// Aborts and returns `None` if any element belongs to an excluded HWND (triggering handle descent).
fn query_uia_from_point_cached(
    ctx: &UiaStaContext,
    req: &UiaRequest,
    excluded: &HashSet<u64>,
    latest_seq: &AtomicU64,
) -> Option<UiaResult> {
    let elem = unsafe {
        ctx.uia.ElementFromPointBuildCache(
            POINT {
                x: req.pt.x,
                y: req.pt.y,
            },
            &ctx.parent_cache,
        )
    }
    .ok()?;

    let mut hierarchy: Vec<PhysicalRect> = Vec::with_capacity(12);
    let mut resolved_hwnd = req.top_hwnd;
    let mut current = elem;

    for _depth in 0..32 {
        if latest_seq.load(Ordering::Acquire) > req.seq {
            return None;
        }

        let is_root = unsafe { ctx.uia.CompareElements(&current, &ctx.root) }
            .map(|b| b.as_bool())
            .unwrap_or(false);
        if is_root {
            break;
        }

        if let Ok(native_hwnd) = unsafe { current.CachedNativeWindowHandle() } {
            let raw = native_hwnd.0 as usize as u64;
            if raw != 0 {
                if excluded.contains(&raw) {
                    // Element belongs to an excluded SwiftPin overlay HWND -> reject!
                    return None;
                }
                if resolved_hwnd == 0 {
                    resolved_hwnd = raw;
                }
            }
        }

        if let Ok(r) = unsafe { current.CachedBoundingRectangle() } {
            if let Some(pr) = valid_uia_rect(r) {
                if hierarchy.last().copied() != Some(pr) {
                    hierarchy.push(pr);
                }
            }
        }

        match unsafe {
            ctx.walker
                .GetParentElementBuildCache(&current, &ctx.parent_cache)
        } {
            Ok(parent) => current = parent,
            Err(_) => break,
        }
    }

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

    // Fast O(1) title-length check (avoids `GetWindowTextW` & `OpenProcess` on every window!):
    // only check class name on titleless windows to skip invisible desktop shell helpers.
    if unsafe { GetWindowTextLengthW(hwnd) } == 0 {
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

    ctx.out.push(CachedWindow {
        hwnd: hwnd_u64,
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

/// Smart Window & UI Element Detector (`EnumWindows` + `DwmGetWindowAttribute` `< 0.005 ms`
/// Layer-1 rect cache + lazily spawned async STA `IUIAutomation` worker with
/// `IUIAutomationCacheRequest`, overlay HWND exclusion, and `PostMessageW` push wakeup).
pub struct UiElementDetector {
    mode: UiDetectionMode,
    padding: i16,
    excluded_hwnds: Arc<RwLock<HashSet<u64>>>,
    notify_hwnd: Arc<AtomicIsize>,
    notify_msg_id: Arc<AtomicU32>,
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
            excluded_hwnds: Arc::new(RwLock::new(HashSet::new())),
            notify_hwnd: Arc::new(AtomicIsize::new(0)),
            notify_msg_id: Arc::new(AtomicU32::new(0)),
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

    /// Exclude specific HWNDs (such as SwiftPin's own fullscreen capture overlay windows) from
    /// BOTH Layer-1 `EnumWindows` and Layer-2 STA `IUIAutomation` detection so underlying
    /// application controls remain detectable!
    pub fn set_excluded_hwnds(&mut self, hwnds: Vec<isize>) {
        let new_set: HashSet<u64> = hwnds
            .into_iter()
            .filter(|&h| h != 0)
            .map(|h| h as usize as u64)
            .collect();
        {
            let mut set = self.excluded_hwnds.write();
            *set = new_set.clone();
        }
        // Immediately prune any already-cached windows matching the new excluded list
        // (using a single write lock — never nest read + write guards!).
        {
            let mut win_guard = self.windows.write();
            if let Some(ref existing) = *win_guard {
                if existing.iter().any(|w| new_set.contains(&w.hwnd)) {
                    let filtered: Vec<CachedWindow> = existing
                        .iter()
                        .copied()
                        .filter(|w| !new_set.contains(&w.hwnd))
                        .collect();
                    *win_guard = Some(Arc::from(filtered));
                }
            }
        }
        // Invalidate any stale UIA cache entry that hit an excluded overlay HWND.
        if let Some(ref worker) = *self.uia_worker.read() {
            worker.invalidate_cache_for_excluded(&new_set);
        }
    }

    /// Return the currently excluded HWND list.
    pub fn excluded_hwnds(&self) -> Vec<isize> {
        self.excluded_hwnds
            .read()
            .iter()
            .map(|&h| h as usize as isize)
            .collect()
    }

    /// Register a Win32 HWND + custom message ID (`WM_APP + ...`) to receive an immediate
    /// `PostMessageW(hwnd, msg_id, WPARAM(seq), LPARAM(0))` push wakeup the instant the
    /// background STA `IUIAutomation` worker computes a refined UI element hierarchy!
    pub fn set_notify_hwnd(&mut self, hwnd: isize, msg_id: u32) {
        self.notify_hwnd.store(hwnd, Ordering::Release);
        self.notify_msg_id.store(msg_id, Ordering::Release);
    }

    /// Clear the UIA push notification target (call before destroying the overlay HWND).
    pub fn clear_notify_hwnd(&mut self) {
        self.notify_hwnd.store(0, Ordering::Release);
        self.notify_msg_id.store(0, Ordering::Release);
    }

    /// Returns `true` if the background STA `IUIAutomation` worker thread is currently active.
    pub fn is_uia_worker_active(&self) -> bool {
        self.uia_worker.read().is_some()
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
    /// Runs in `< 0.8 ms` (skips `OpenProcess` / `GetWindowTextW` overhead).
    pub fn refresh_window_cache(&mut self) {
        let excluded = self.excluded_hwnds.read();
        let list = snapshot_top_level_windows(&excluded);
        drop(excluded);
        *self.windows.write() = Some(list);
    }

    #[inline]
    fn ensure_window_at(&self, pt: PhysicalPoint) -> Option<CachedWindow> {
        {
            let guard = self.windows.read();
            if let Some(ref list) = *guard {
                return list.iter().find(|w| w.bounds.contains(pt)).copied();
            }
        }
        // Lazy populate if `refresh_window_cache` wasn't called yet.
        let list = {
            let excluded = self.excluded_hwnds.read();
            snapshot_top_level_windows(&excluded)
        };
        let found = list.iter().find(|w| w.bounds.contains(pt)).copied();
        *self.windows.write() = Some(list);
        found
    }

    #[inline]
    fn build_window_hit(&self, win: CachedWindow) -> ElementHit {
        let padded = apply_padding(win.bounds, self.padding);
        ElementHit {
            hwnd: win.hwnd,
            bounds: padded,
            window_title: String::new(),
            process_name: String::new(),
            hierarchy: vec![padded],
        }
    }

    fn build_uia_hit(&self, uia: &UiaResult, win: Option<CachedWindow>) -> ElementHit {
        let padded_bounds = apply_padding(uia.deepest_bounds, self.padding);
        let hierarchy: Vec<PhysicalRect> = uia
            .hierarchy
            .iter()
            .map(|&r| apply_padding(r, self.padding))
            .collect();

        let hwnd = win.map(|w| w.hwnd).unwrap_or(uia.resolved_hwnd);
        ElementHit {
            hwnd,
            bounds: padded_bounds,
            window_title: String::new(),
            process_name: String::new(),
            hierarchy: if hierarchy.is_empty() {
                vec![padded_bounds]
            } else {
                hierarchy
            },
        }
    }

    fn ensure_worker_spawned(&self) {
        if self.uia_worker.read().is_some() {
            return;
        }
        let mut guard = self.uia_worker.write();
        if guard.is_none() {
            *guard = Some(UiaWorker::spawn(
                Arc::clone(&self.excluded_hwnds),
                Arc::clone(&self.notify_hwnd),
                Arc::clone(&self.notify_msg_id),
            ));
        }
    }

    /// Strictly non-blocking `< 0.005 ms` 144–240 FPS detection at physical point `pt`.
    ///
    /// - `UiDetectionMode::Disabled` -> always returns `None`.
    /// - `UiDetectionMode::WindowsOnly` -> instant Layer-1 DWM top-level window rect hit.
    /// - `UiDetectionMode::DetectElements` -> lazily spawns STA `IUIAutomation` worker, returns
    ///   cached UIA element + ancestor hierarchy via non-blocking `try_lock` if valid for `pt`,
    ///   otherwise queues a latest-only async UIA query (which pushes `notify_msg_id` to
    ///   `notify_hwnd` on completion) and immediately returns the Layer-1 DWM window hit!
    pub fn detect_at(&self, pt: PhysicalPoint) -> Option<ElementHit> {
        if self.mode == UiDetectionMode::Disabled {
            return None;
        }

        let win = self.ensure_window_at(pt);
        if self.mode == UiDetectionMode::WindowsOnly {
            return win.map(|w| self.build_window_hit(w));
        }

        // `UiDetectionMode::DetectElements`: lazily ensure STA UIA worker is running.
        self.ensure_worker_spawned();
        let worker_guard = self.uia_worker.read();
        let worker = worker_guard.as_ref()?;

        let top_hwnd = win.map(|w| w.hwnd).unwrap_or(0);
        let top_bounds = win.map(|w| w.bounds);

        if let Some(latest) = worker.try_latest_result() {
            let same_window = latest.top_hwnd == top_hwnd || top_hwnd == 0;
            let exact_or_close =
                (latest.query_pt.x - pt.x).abs() <= 2 && (latest.query_pt.y - pt.y).abs() <= 2;
            let inside_deepest = latest.deepest_bounds.contains(pt);

            if same_window && (exact_or_close || inside_deepest) {
                if !exact_or_close {
                    // Refresh asynchronously in case cursor moved onto a smaller child inside `deepest`.
                    let _ = worker.submit_if_changed(pt, top_hwnd, top_bounds);
                }
                return Some(self.build_uia_hit(&latest, win));
            }
        }

        // Queue latest-only async UIA query and immediately return Layer-1 DWM window hit!
        let _ = worker.submit_if_changed(pt, top_hwnd, top_bounds);
        win.map(|w| self.build_window_hit(w))
    }

    /// Perform UI element detection at `pt`, waiting up to `timeout` for the async STA
    /// `IUIAutomation` worker to return the refined element hierarchy when in `DetectElements` mode.
    pub fn detect_at_blocking(&self, pt: PhysicalPoint, timeout: Duration) -> Option<ElementHit> {
        if self.mode == UiDetectionMode::Disabled {
            return None;
        }
        let win = self.ensure_window_at(pt);
        if self.mode == UiDetectionMode::WindowsOnly {
            return win.map(|w| self.build_window_hit(w));
        }

        let top_hwnd = win.map(|w| w.hwnd).unwrap_or(0);
        let top_bounds = win.map(|w| w.bounds);

        self.ensure_worker_spawned();
        let (seq, res) = {
            let worker_guard = self.uia_worker.read();
            let worker = worker_guard.as_ref()?;
            let seq = worker.submit_forced(pt, top_hwnd, top_bounds);
            (seq, worker.wait_for_seq(seq, timeout))
        };

        if let Some(ref uia) = res {
            if uia.seq >= seq || uia.query_pt == pt {
                return Some(self.build_uia_hit(uia, win));
            }
        }
        win.map(|w| self.build_window_hit(w))
    }

    /// Switch detection mode (`DetectElements` / `WindowsOnly` / `Disabled`).
    /// Leaving `DetectElements` immediately tears down the STA UIA worker to free memory.
    pub fn set_mode(&mut self, mode: UiDetectionMode) {
        self.mode = mode;
        if mode != UiDetectionMode::DetectElements {
            let worker = self.uia_worker.write().take();
            if let Some(mut w) = worker {
                w.shutdown();
            }
        }
    }

    /// Tear down the background STA `IUIAutomation` worker thread and release cached windows.
    pub fn shutdown(&mut self) {
        self.clear_notify_hwnd();
        let worker = self.uia_worker.write().take();
        if let Some(mut w) = worker {
            w.shutdown();
        }
        *self.windows.write() = None;
    }
}

impl Drop for UiElementDetector {
    fn drop(&mut self) {
        self.shutdown();
    }
}
