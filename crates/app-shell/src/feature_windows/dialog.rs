//! Native feature dialogs. Keep design coordinates at 96 DPI and change the viewport
//! (including the scroll range), never the user's font scale, to fit a small display.
use super::layout::{Kind, Layout, STATUS, rect};
use super::{FeatureWindowError, FontBundle, UiKit, dip, set_font, to_wide};
use crate::dialog_style::{self, Skin};
use std::cell::{Cell, RefCell};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    HDM_GETITEMCOUNT, LVM_GETHEADER, LVM_SETBKCOLOR, LVM_SETCOLUMNWIDTH, LVM_SETTEXTBKCOLOR,
    LVM_SETTEXTCOLOR, SetScrollInfo,
};
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForMonitor, GetDpiForSystem, GetDpiForWindow,
    GetSystemMetricsForDpi, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, SetFocus, VK_CONTROL, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_RETURN,
    VK_RIGHT, VK_SHIFT, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PCWSTR};

fn work_area(monitor: HMONITOR) -> RECT {
    unsafe {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            info.rcWork
        } else {
            rect(
                0,
                0,
                GetSystemMetrics(SM_CXSCREEN),
                GetSystemMetrics(SM_CYSCREEN),
            )
        }
    }
}

pub(super) fn active_display() -> (RECT, i32) {
    unsafe {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut dpi = GetDpiForSystem();
        let mut dy = dpi;
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dy);
        (work_area(monitor), dpi.max(96) as i32)
    }
}

fn fit(work: RECT, desired: RECT, dpi: i32, center: bool) -> RECT {
    let small = work.right - work.left < dip(720, dpi) || work.bottom - work.top < dip(480, dpi);
    let padding = if !center {
        0
    } else if small {
        dip(4, dpi)
    } else {
        dip(12, dpi)
    };
    let max_w = (work.right - work.left - 2 * padding).max(1);
    let max_h = (work.bottom - work.top - 2 * padding).max(1);
    let w = (desired.right - desired.left).clamp(1, max_w);
    let h = (desired.bottom - desired.top).clamp(1, max_h);
    let x = if center {
        work.left + (work.right - work.left - w) / 2
    } else {
        desired.left.clamp(work.left, work.right - w)
    };
    let y = if center {
        work.top + (work.bottom - work.top - h) / 2
    } else {
        desired.top.clamp(work.top, work.bottom - h)
    };
    rect(x, y, w, h)
}

fn outer(kind: Kind, dpi: i32, style: WINDOW_STYLE, work: RECT) -> RECT {
    let (w, h) = kind.ideal();
    let mut r = rect(0, 0, dip(w, dpi), dip(h, dpi));
    unsafe {
        let _ = AdjustWindowRectExForDpi(&mut r, style, false, WINDOW_EX_STYLE(0), dpi as u32);
    }
    fit(work, r, dpi, true)
}

/// A move between displays with the same scale doesn't generate WM_DPICHANGED.
/// Recheck the usable area after the move, including a newly docked taskbar.
pub(super) fn refit_on_work_area_change(hwnd: HWND, msg: u32, wp: WPARAM) {
    if !matches!(msg, WM_EXITSIZEMOVE | WM_DISPLAYCHANGE)
        && !(msg == WM_SETTINGCHANGE && wp.0 == SPI_SETWORKAREA.0 as usize)
    {
        return;
    }
    unsafe {
        let mut old = RECT::default();
        if IsIconic(hwnd).as_bool()
            || IsZoomed(hwnd).as_bool()
            || GetWindowRect(hwnd, &mut old).is_err()
        {
            return;
        }
        let work = work_area(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST));
        let new = fit(work, old, GetDpiForWindow(hwnd) as i32, false);
        if new != old {
            move_to(hwnd, new);
        }
    }
}

fn child(hwnd: HWND, id: u16) -> HWND {
    unsafe { GetDlgItem(Some(hwnd), id as i32).unwrap_or_default() }
}

fn control_class(hwnd: HWND) -> String {
    let mut buf = [0u16; 48];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..len.max(0) as usize]).to_ascii_lowercase()
}

fn move_to(hwnd: HWND, r: RECT) {
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            None,
            r.left,
            r.top,
            (r.right - r.left).max(1),
            (r.bottom - r.top).max(1),
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

/// Keep the row number legible and divide the remaining width between data columns.
/// Wide tables can scroll horizontally without squeezing text down to single characters.
pub(super) fn fit_table_columns(grid: HWND, dpi: i32) {
    unsafe {
        let header = HWND(SendMessageW(grid, LVM_GETHEADER, None, None).0 as _);
        if header.0.is_null() {
            return;
        }
        let n = SendMessageW(header, HDM_GETITEMCOUNT, None, None).0 as i32 - 1;
        let mut r = RECT::default();
        if n < 1 || GetClientRect(grid, &mut r).is_err() || r.right <= 1 {
            return;
        }
        let number = dip(46, dpi);
        let room = r.right - number;
        let width = (room / n).max(dip(86, dpi));
        for i in 0..=n {
            let px = if i == 0 {
                number
            } else if i == n {
                width.max(room - width * (n - 1))
            } else {
                width
            };
            SendMessageW(
                grid,
                LVM_SETCOLUMNWIDTH,
                Some(WPARAM(i as usize)),
                Some(LPARAM(px as isize)),
            );
        }
    }
}

struct View {
    kind: Kind,
    dark: bool,
    dpi: i32,
    fonts: FontBundle,
    layout: Layout,
    offset: [i32; 2],
    viewport: [i32; 2],
    extent: [i32; 2],
}

impl View {
    fn px(&self, r: RECT) -> RECT {
        let [x, y] = self.offset;
        RECT {
            left: dip(r.left, self.dpi) - x,
            top: dip(r.top, self.dpi) - y,
            right: dip(r.right, self.dpi) - x,
            bottom: dip(r.bottom, self.dpi) - y,
        }
    }

    fn relayout(&mut self, hwnd: HWND, reset_fonts: bool) {
        unsafe {
            if IsIconic(hwnd).as_bool() {
                return;
            }
            let mut client = RECT::default();
            if GetClientRect(hwnd, &mut client).is_err() {
                return;
            }
            let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            let dpi = self.dpi;
            let vx = GetSystemMetricsForDpi(SM_CXVSCROLL, dpi as u32);
            let hy = GetSystemMetricsForDpi(SM_CYHSCROLL, dpi as u32);
            let width = client.right + if style & WS_VSCROLL.0 != 0 { vx } else { 0 };
            let height = client.bottom + if style & WS_HSCROLL.0 != 0 { hy } else { 0 };
            let mut w = width;
            let mut h = height;
            // One scrollbar can require the other or cross a toolbar's wrap breakpoint.
            for _ in 0..3 {
                let (mw, mh) = self.kind.minimum(w * 96 / dpi);
                w = width - if dip(mh, dpi) > h { vx } else { 0 };
                h = height - if dip(mw, dpi) > w { hy } else { 0 };
            }
            self.viewport = [w.max(1), h.max(1)];
            self.layout = Layout::new(self.kind, w * 96 / dpi, h * 96 / dpi);
            self.extent = [dip(self.layout.width, dpi), dip(self.layout.height, dpi)];
            for (i, bar) in [SB_HORZ, SB_VERT].into_iter().enumerate() {
                self.offset[i] =
                    self.offset[i].clamp(0, (self.extent[i] - self.viewport[i]).max(0));
                let info = SCROLLINFO {
                    cbSize: size_of::<SCROLLINFO>() as _,
                    fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
                    nMin: 0,
                    nMax: self.extent[i] - 1,
                    nPage: self.viewport[i] as u32,
                    nPos: self.offset[i],
                    ..Default::default()
                };
                SetScrollInfo(hwnd, bar, &info, true);
            }
            if reset_fonts {
                set_font(hwnd, self.fonts.regular);
                if self.kind == Kind::Table {
                    set_font(child(hwnd, 322), self.fonts.regular);
                }
                dialog_style::style_controls(
                    hwnd,
                    self.dark,
                    &[self.kind.primary(), STATUS],
                    dpi,
                    false,
                );
            }
            let skin = Skin::new(self.dark);
            for &(id, r) in &self.layout.controls {
                let c = child(hwnd, id);
                if c.0.is_null() {
                    continue;
                }
                let mut bounds = self.px(r);
                if reset_fonts {
                    let font = match id {
                        STATUS => self.fonts.small,
                        408 | 409 | 507 => self.fonts.mono,
                        _ if id == self.kind.primary() => self.fonts.bold,
                        _ => self.fonts.regular,
                    };
                    set_font(c, font);
                }
                let class = control_class(c);
                match class.as_str() {
                    "edit" if GetWindowLongW(c, GWL_STYLE) & ES_MULTILINE == 0 => {
                        // Let the EDIT own its caret, selection, undo and IME. The surrounding
                        // rounded field and its focus border are painted on the parent.
                        let pad = dip(6, dpi);
                        bounds.left += pad;
                        bounds.right -= pad;
                        bounds.top +=
                            ((bounds.bottom - bounds.top - self.fonts.line_height) / 2).max(0);
                        bounds.bottom -= dip(1, dpi);
                    }
                    "edit" | "listbox" => bounds = dialog_style::inset(bounds, dip(5, dpi)),
                    "combobox" => {
                        let view_h = (bounds.bottom - bounds.top - 6).max(1);
                        SendMessageW(
                            c,
                            CB_SETITEMHEIGHT,
                            Some(WPARAM(0)),
                            Some(LPARAM(dip(26, dpi) as isize)),
                        );
                        SendMessageW(
                            c,
                            CB_SETITEMHEIGHT,
                            Some(WPARAM(usize::MAX)),
                            Some(LPARAM(view_h as isize)),
                        );
                        SendMessageW(
                            c,
                            CB_SETDROPPEDWIDTH,
                            Some(WPARAM(
                                (bounds.right - bounds.left).max(dip(232, dpi)) as usize
                            )),
                            None,
                        );
                        bounds.bottom += dip(218, dpi);
                    }
                    "syslistview32" => {
                        bounds = dialog_style::inset(bounds, dip(2, dpi));
                        for (msg, color) in [
                            (LVM_SETBKCOLOR, skin.field),
                            (LVM_SETTEXTBKCOLOR, skin.field),
                            (LVM_SETTEXTCOLOR, skin.text),
                        ] {
                            SendMessageW(c, msg, None, Some(LPARAM(color.0 as isize)));
                        }
                        let header = HWND(SendMessageW(c, LVM_GETHEADER, None, None).0 as _);
                        if reset_fonts && !header.0.is_null() {
                            set_font(header, self.fonts.bold);
                        }
                        let mut old = RECT::default();
                        let _ = GetWindowRect(c, &mut old);
                        move_to(c, bounds);
                        if reset_fonts
                            || old.right - old.left != bounds.right - bounds.left
                            || old.bottom - old.top != bounds.bottom - bounds.top
                        {
                            fit_table_columns(c, dpi);
                        }
                        continue;
                    }
                    _ => {}
                }
                move_to(c, bounds);
                if class == "combobox" {
                    // Native combo height depends on font metrics, theme and Windows version.
                    // Centre the collapsed control using the height Windows actually chose.
                    let mut actual = RECT::default();
                    if GetWindowRect(c, &mut actual).is_ok() {
                        let y = self.px(r);
                        let delta = (y.bottom - y.top - (actual.bottom - actual.top)) / 2;
                        if delta != 0 {
                            let _ = SetWindowPos(
                                c,
                                None,
                                bounds.left,
                                y.top + delta,
                                0,
                                0,
                                SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER,
                            );
                        }
                    }
                }
            }
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }

    fn scroll(&mut self, hwnd: HWND, axis: usize, cmd: i32, wheel: i32) {
        let pos = self.offset[axis];
        let page = self.viewport[axis];
        let step = dip(36, self.dpi);
        let next = match cmd {
            -1 => pos - wheel * step / 120,
            0 => pos - step,
            1 => pos + step,
            2 => pos - page,
            3 => pos + page,
            4 | 5 => unsafe {
                let mut si = SCROLLINFO {
                    cbSize: size_of::<SCROLLINFO>() as _,
                    fMask: SIF_TRACKPOS,
                    ..Default::default()
                };
                if GetScrollInfo(hwnd, [SB_HORZ, SB_VERT][axis], &mut si).is_err() {
                    return;
                }
                si.nTrackPos
            },
            6 => 0,
            7 => self.extent[axis],
            _ => return,
        };
        self.offset[axis] = next.clamp(0, (self.extent[axis] - page).max(0));
        if self.offset[axis] != pos {
            self.relayout(hwnd, false);
        }
    }

    fn reveal(&mut self, hwnd: HWND, id: u16) {
        if let Some((_, r)) = self.layout.controls.iter().find(|&&(cid, _)| cid == id) {
            let b = self.px(*r);
            let old = self.offset;
            for (axis, (start, end)) in [(b.left, b.right), (b.top, b.bottom)]
                .into_iter()
                .enumerate()
            {
                let space = self.viewport[axis] - (end - start);
                let margin = dip(10, self.dpi).min(space.max(0) / 2);
                self.offset[axis] += if start < margin {
                    start - margin
                } else {
                    (end + margin - self.viewport[axis]).max(0)
                };
            }
            if self.offset != old {
                self.relayout(hwnd, false);
            }
        }
    }

    fn paint(&self, hwnd: HWND, dc: HDC) {
        let skin = Skin::new(self.dark);
        let d = |x| dip(x, self.dpi);
        let saved = unsafe { SaveDC(dc) };
        let preview = self.px(self.layout.preview);
        if preview.right > preview.left {
            unsafe {
                let _ =
                    ExcludeClipRect(dc, preview.left, preview.top, preview.right, preview.bottom);
            }
        }
        dialog_style::fill(dc, rect(0, 0, self.viewport[0], self.viewport[1]), skin.bg);
        for &r in &self.layout.panels {
            dialog_style::round(dc, self.px(r), d(12), skin.card, skin.line);
        }
        for &(r, s, title) in &self.layout.labels {
            let (font, ink) = if title {
                (self.fonts.heading, skin.text)
            } else {
                (self.fonts.regular, skin.muted)
            };
            dialog_style::label(dc, self.px(r), font, ink, s, DT_LEFT);
        }
        let focus = unsafe { GetFocus() };
        for &(id, rc) in &self.layout.controls {
            let ctrl = child(hwnd, id);
            if matches!(
                control_class(ctrl).as_str(),
                "edit" | "listbox" | "syslistview32"
            ) {
                dialog_style::round(
                    dc,
                    self.px(rc),
                    d(6),
                    skin.field,
                    if focus == ctrl { skin.tint } else { skin.line },
                );
            }
        }
        unsafe {
            let _ = RestoreDC(dc, saved);
        }
    }
}

// The window is owned by this thread. Win32 sends synchronous notifications during
// SetWindowPos, SetWindowText and DestroyWindow. Never re-borrow mutable feature state.
type Handler<'a> = dyn FnMut(HWND, i32, u32, WPARAM, LPARAM) -> Option<LRESULT> + 'a;
struct Runner<'a> {
    closed: Cell<bool>,
    view: RefCell<View>,
    family: &'a str,
    dispatch: RefCell<&'a mut Handler<'a>>,
}

impl Runner<'_> {
    fn send(&self, hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        let dpi = self.view.try_borrow().ok()?.dpi;
        self.dispatch.try_borrow_mut().ok()?(hwnd, dpi, msg, w, l)
    }
}

pub(super) fn area(hwnd: HWND, id: u16) -> RECT {
    // Only called by the live dialog's dispatcher.
    let runner = unsafe { &*(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Runner<'_>) };
    let v = runner.view.borrow();
    let r = match id {
        0 => v.layout.preview,
        1 => v.layout.secondary,
        _ => v
            .layout
            .controls
            .iter()
            .find(|&&(i, _)| i == id)
            .map(|&(_, r)| r)
            .unwrap_or_default(),
    };
    v.px(r)
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Runner<'_>;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, w, l);
        }
        refit_on_work_area_change(hwnd, msg, w);
        let runner = &*ptr;
        if matches!(
            msg,
            WM_SIZE | WM_DPICHANGED | WM_HSCROLL | WM_VSCROLL | WM_MOUSEWHEEL
        ) && GetDlgCtrlID(GetFocus()) == 322
            && GetFocus() == child(hwnd, 322)
        {
            // Commit an active table editor before its grid cell moves.
            let _ = SetFocus(Some(child(hwnd, 317)));
        }
        match msg {
            WM_DESTROY => {
                runner.closed.set(true);
                runner.send(hwnd, msg, w, l);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                return LRESULT(0);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT | WM_PRINTCLIENT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = if msg == WM_PAINT {
                    BeginPaint(hwnd, &mut ps)
                } else {
                    HDC(w.0 as *mut _)
                };
                if let Ok(v) = runner.view.try_borrow() {
                    v.paint(hwnd, dc);
                }
                runner.send(hwnd, WM_PAINT, WPARAM(dc.0 as usize), l);
                if msg == WM_PAINT {
                    let _ = EndPaint(hwnd, &ps);
                }
                return LRESULT(0);
            }
            WM_SIZE => {
                if let Ok(mut v) = runner.view.try_borrow_mut() {
                    v.relayout(hwnd, false);
                }
                return LRESULT(0);
            }
            WM_DPICHANGED if l.0 != 0 => {
                let dpi = (w.0 as i32 & 0xffff).max(96);
                let suggested = *(l.0 as *const RECT);
                let work = work_area(MonitorFromRect(&suggested, MONITOR_DEFAULTTONEAREST));
                if let Ok(mut v) = runner.view.try_borrow_mut() {
                    let old = std::mem::replace(&mut v.fonts, FontBundle::new(runner.family, dpi));
                    v.offset = v.offset.map(|x| x * dpi / v.dpi);
                    v.dpi = dpi;
                    if !IsZoomed(hwnd).as_bool() {
                        move_to(hwnd, fit(work, suggested, dpi, false));
                    }
                    v.relayout(hwnd, true);
                    drop(old);
                }
                return LRESULT(0);
            }
            WM_GETMINMAXINFO if l.0 != 0 => {
                let result = DefWindowProcW(hwnd, msg, w, l);
                if let Ok(v) = runner.view.try_borrow() {
                    let m = &mut *(l.0 as *mut MINMAXINFO);
                    let work = work_area(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST));
                    m.ptMinTrackSize.x = dip(360, v.dpi).min(work.right - work.left);
                    m.ptMinTrackSize.y = dip(
                        if matches!(v.kind, Kind::Rename(_)) {
                            180
                        } else {
                            250
                        },
                        v.dpi,
                    )
                    .min(work.bottom - work.top);
                }
                return result;
            }
            WM_HSCROLL | WM_VSCROLL if l.0 == 0 => {
                if let Ok(mut v) = runner.view.try_borrow_mut() {
                    v.scroll(hwnd, usize::from(msg == WM_VSCROLL), w.0 as i32 & 0xffff, 0);
                }
                return LRESULT(0);
            }
            WM_MOUSEWHEEL => {
                let Ok(mut v) = runner.view.try_borrow_mut() else {
                    return LRESULT(0);
                };
                let axis = usize::from(w.0 & 4 == 0 && v.extent[1] > v.viewport[1]);
                let p = v.px(v.layout.preview);
                let mouse = POINT {
                    x: l.0 as i16 as _,
                    y: (l.0 >> 16) as i16 as _,
                };
                let mut pt = mouse;
                let _ = ScreenToClient(hwnd, &mut pt);
                if v.extent[axis] > v.viewport[axis]
                    && !(v.kind == Kind::Stitch && PtInRect(&p, pt).as_bool())
                {
                    v.scroll(hwnd, axis, -1, (w.0 >> 16) as i16 as i32);
                    return LRESULT(0);
                }
            }
            WM_COMMAND if matches!((w.0 >> 16) as u32, EN_SETFOCUS | EN_KILLFOCUS) => {
                let id = w.0 as u16;
                if let Ok(v) = runner.view.try_borrow() {
                    if let Some((_, r)) = v.layout.controls.iter().find(|&&(cid, _)| cid == id) {
                        let _ = InvalidateRect(Some(hwnd), Some(&v.px(*r)), false);
                    }
                }
            }
            _ => {}
        }
        if let Some(res) = runner.send(hwnd, msg, w, l) {
            return res;
        }
        DefWindowProcW(hwnd, msg, w, l)
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run_modal_window<T>(
    class_name: &str,
    title: &str,
    kind: Kind,
    dark: bool,
    family: &str,
    state: &mut T,
    init: impl FnOnce(HWND, &UiKit<'_>, &mut T),
    mut handler: impl FnMut(HWND, i32, u32, WPARAM, LPARAM, &mut T) -> Option<LRESULT>,
) -> Result<(), FeatureWindowError> {
    let class = to_wide(class_name);
    let title = to_wide(title);
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(PCWSTR::null())
            .map_err(|e| FeatureWindowError::Window(e.to_string()))?
            .into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: inst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let (work, dpi) = active_display();
        let popup = matches!(kind, Kind::Rename(_));
        let style = if popup {
            WS_POPUP | WS_SYSMENU | WS_CAPTION | WS_CLIPCHILDREN
        } else {
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN
        };
        let (extra, owner) = match kind {
            Kind::Rename(owner) => (
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                (!owner.0.is_null()).then_some(owner),
            ),
            _ => (WINDOW_EX_STYLE(0), None),
        };
        let r = outer(kind, dpi, style, work);
        let hwnd = CreateWindowExW(
            extra,
            PCWSTR(class.as_ptr()),
            PCWSTR(title.as_ptr()),
            style,
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            owner,
            None,
            Some(inst),
            None,
        )
        .map_err(|e| FeatureWindowError::Window(format!("无法创建功能窗口 {e}")))?;
        let dpi = (GetDpiForWindow(hwnd) as i32).max(96);
        move_to(hwnd, outer(kind, dpi, style, work));
        let use_dark = BOOL::from(dark);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const use_dark).cast(),
            size_of::<BOOL>() as _,
        );
        let fonts = FontBundle::new(family, dpi);
        init(hwnd, &UiKit { fonts: &fonts, dpi }, state);
        let mut dispatch = |h, d, m, w, l| handler(h, d, m, w, l, state);
        let runner = Runner {
            closed: Cell::new(false),
            family,
            dispatch: RefCell::new(&mut dispatch),
            view: RefCell::new(View {
                kind,
                dark,
                dpi,
                fonts,
                layout: Layout::new(kind, 0, 0),
                offset: [0; 2],
                viewport: [0; 2],
                extent: [0; 2],
            }),
        };
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&raw const runner) as isize);
        runner.view.borrow_mut().relayout(hwnd, true);
        #[cfg(test)]
        if preview::render_if_requested(hwnd, &runner) {
            let _ = DestroyWindow(hwnd);
            return Ok(());
        }
        let _ = ShowWindow(hwnd, SW_SHOW);
        if popup {
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(Some(child(hwnd, 7101)));
        }
        let mut msg = MSG::default();
        while !runner.closed.get() {
            let ret = GetMessageW(&mut msg, None, 0, 0).0;
            if ret == 0 {
                PostQuitMessage(msg.wParam.0 as i32);
                break;
            }
            if ret < 0 {
                break;
            }
            if msg.message == WM_KEYDOWN && (msg.hwnd == hwnd || IsChild(hwnd, msg.hwnd).as_bool())
            {
                let vk = msg.wParam.0 as u16;
                if vk == VK_TAB.0 {
                    let reverse = GetKeyState(VK_SHIFT.0 as i32) < 0;
                    let current = (msg.hwnd != hwnd).then_some(msg.hwnd);
                    if let Ok(next) = GetNextDlgTabItem(hwnd, current, reverse) {
                        runner
                            .view
                            .borrow_mut()
                            .reveal(hwnd, GetDlgCtrlID(next) as u16);
                        let _ = SetFocus(Some(next));
                    }
                    continue;
                }
                let class = control_class(msg.hwnd);
                let dropped = class == "combobox"
                    && SendMessageW(msg.hwnd, CB_GETDROPPEDSTATE, None, None).0 != 0;
                if !dropped && vk == VK_RETURN.0 && class == "button" {
                    SendMessageW(msg.hwnd, BM_CLICK, None, None);
                    continue;
                }
                let forward = GetKeyState(VK_CONTROL.0 as i32) < 0
                    || vk == VK_RETURN.0
                    || vk == VK_ESCAPE.0
                    || (class == "button"
                        && [VK_LEFT, VK_RIGHT, VK_HOME, VK_END]
                            .iter()
                            .any(|k| k.0 == vk));
                if forward
                    && !dropped
                    && msg.hwnd != hwnd
                    && runner
                        .send(hwnd, WM_KEYDOWN, msg.wParam, msg.lParam)
                        .is_some()
                {
                    continue;
                }
                if vk == VK_ESCAPE.0 && !dropped {
                    let _ = DestroyWindow(hwnd);
                    continue;
                }
                if vk == VK_RETURN.0
                    && !dropped
                    && matches!(kind, Kind::Save | Kind::Capture | Kind::Rename(_))
                {
                    SendMessageW(child(hwnd, kind.primary()), BM_CLICK, None, None);
                    continue;
                }
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if IsWindow(Some(hwnd)).as_bool() {
            let _ = DestroyWindow(hwnd);
        }
    }
    Ok(())
}

#[cfg(test)]
mod preview;
