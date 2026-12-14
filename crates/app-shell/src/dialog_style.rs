//! Shared colours and control chrome for native feature windows and capture toolbars.
//! Windows still owns focus, accessibility, keyboard handling, IME and the open combo list.
use core_types::config::ThemeMode;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::Controls::{
    HDM_GETITEMCOUNT, HDM_GETITEMRECT, LVM_GETHEADER, TBM_GETTHUMBRECT, WM_MOUSELEAVE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, IsWindowEnabled, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

pub(crate) fn is_dark(mode: ThemeMode) -> bool {
    match mode {
        ThemeMode::Dark => true,
        ThemeMode::Light => false,
        ThemeMode::System => unsafe {
            let mut light = 1u32;
            let mut size = 4;
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
                w!("AppsUseLightTheme"),
                RRF_RT_REG_DWORD,
                None,
                Some((&raw mut light).cast()),
                Some(&mut size),
            )
            .is_ok()
                && light == 0
        },
    }
}

pub(super) const fn rgb(hex: u32) -> COLORREF {
    COLORREF((hex & 0xff) << 16 | (hex & 0xff00) | hex >> 16)
}

#[derive(Clone, Copy)]
pub(super) struct Skin {
    pub bg: COLORREF,
    pub card: COLORREF,
    pub field: COLORREF,
    pub line: COLORREF,
    pub text: COLORREF,
    pub muted: COLORREF,
    pub accent: COLORREF,
    pub hover: COLORREF,
    pub tint: COLORREF,
    pub canvas: COLORREF,
}

impl Skin {
    pub fn new(dark: bool) -> Self {
        if dark {
            Self {
                bg: rgb(0x161a21),
                card: rgb(0x20262f),
                field: rgb(0x2a313d),
                line: rgb(0x414c5e),
                text: rgb(0xf0f4fc),
                muted: rgb(0xb4bfd1),
                accent: rgb(0x3875e5),
                hover: rgb(0x38465f),
                tint: rgb(0x91bbff),
                canvas: rgb(0x11151c),
            }
        } else {
            Self {
                bg: rgb(0xf1f4f9),
                card: rgb(0xffffff),
                field: rgb(0xf8fafd),
                line: rgb(0xd9e1ee),
                text: rgb(0x1c273b),
                muted: rgb(0x52637c),
                accent: rgb(0x2264da),
                hover: rgb(0xe9f1ff),
                tint: rgb(0x195bc7),
                canvas: rgb(0xe7ecf4),
            }
        }
    }
}

pub(super) fn inset(mut r: RECT, n: i32) -> RECT {
    r.left += n;
    r.top += n;
    r.right -= n;
    r.bottom -= n;
    r
}

pub(super) fn fill(dc: HDC, r: RECT, c: COLORREF) {
    unsafe {
        SetDCBrushColor(dc, c);
        FillRect(dc, &r, HBRUSH(GetStockObject(DC_BRUSH).0));
    }
}

pub(super) fn round(dc: HDC, r: RECT, radius: i32, bg: COLORREF, border: COLORREF) {
    unsafe {
        let brush = SelectObject(dc, GetStockObject(DC_BRUSH));
        let pen = SelectObject(dc, GetStockObject(DC_PEN));
        SetDCBrushColor(dc, bg);
        SetDCPenColor(dc, border);
        let _ = RoundRect(dc, r.left, r.top, r.right, r.bottom, 2 * radius, 2 * radius);
        SelectObject(dc, pen);
        SelectObject(dc, brush);
    }
}

pub(super) fn label(
    dc: HDC,
    mut r: RECT,
    font: HFONT,
    col: COLORREF,
    s: &str,
    align: DRAW_TEXT_FORMAT,
) {
    // Empty native fields have no glyphs. Do not pass a dangling Vec pointer to DrawTextW.
    if s.is_empty() || r.right <= r.left || r.bottom <= r.top {
        return;
    }
    unsafe {
        let old = SelectObject(dc, HGDIOBJ(font.0));
        SetTextColor(dc, col);
        SetBkMode(dc, TRANSPARENT);
        let mut buf: Vec<_> = s.encode_utf16().collect();
        DrawTextW(
            dc,
            &mut buf,
            &mut r,
            align | DT_NOPREFIX | DT_END_ELLIPSIS | DT_SINGLELINE | DT_VCENTER,
        );
        SelectObject(dc, old);
    }
}

// All subclass state fits in a DWORD_PTR. No borrowed app state is held across native callbacks.
const PARENT: usize = 1;
const BUTTON: usize = 2;
const CHECK: usize = 3;
const COMBO: usize = 4;
const SLIDER: usize = 5;
const STATUS: usize = 6;
const FIELD: usize = 7;
const HEADER: usize = 8;
const FOOTER: usize = 8;
const DARK: usize = 1;
const PRIMARY: usize = 2;
const BAR: usize = 4;

pub(crate) fn style_toolbar(hwnd: HWND, dark: bool, primary: &[u16], dpi: i32) {
    style_controls(hwnd, dark, primary, dpi, true);
}

pub(super) fn style_controls(hwnd: HWND, dark: bool, primary: &[u16], dpi: i32, toolbar: bool) {
    let data = ((dpi as usize) << 8) | usize::from(dark) | if toolbar { BAR } else { 0 };
    unsafe {
        let _ = SetWindowSubclass(hwnd, Some(style_proc), PARENT, data);
        let mut child = GetWindow(hwnd, GW_CHILD);
        while let Ok(c) = child {
            child = GetWindow(c, GW_HWNDNEXT);
            let mut class = [0u16; 48];
            let n = GetClassNameW(c, &mut class).max(0) as usize;
            let role = match String::from_utf16_lossy(&class[..n])
                .to_ascii_lowercase()
                .as_str()
            {
                "button" if GetWindowLongW(c, GWL_STYLE) & BS_TYPEMASK == BS_AUTOCHECKBOX => CHECK,
                "button" => BUTTON,
                "edit" if !toolbar && GetWindowLongW(c, GWL_STYLE) & ES_MULTILINE == 0 => FIELD,
                "combobox" => COMBO,
                "msctls_trackbar32" => SLIDER,
                "static" => STATUS,
                "syslistview32" => {
                    let header = HWND(SendMessageW(c, LVM_GETHEADER, None, None).0 as _);
                    if !header.0.is_null() {
                        let _ = SetWindowSubclass(header, Some(style_proc), HEADER, data);
                    }
                    continue;
                }
                _ => continue,
            };
            let primary_flag = if primary.contains(&(GetDlgCtrlID(c) as u16)) {
                PRIMARY
            } else {
                0
            };
            let footer = if !toolbar
                && matches!(GetDlgCtrlID(c),318..=321|411|508|618|619|710|711|809..=812|916..=918|7102|7103)
            {
                FOOTER
            } else {
                0
            };
            let _ = SetWindowSubclass(c, Some(style_proc), role, data | primary_flag | footer);
            let _ = InvalidateRect(Some(c), None, false);
        }
    }
}

unsafe extern "system" fn style_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    role: usize,
    data: usize,
) -> LRESULT {
    unsafe {
        if msg == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(hwnd, Some(style_proc), role);
            return DefSubclassProc(hwnd, msg, wp, lp);
        }
        if matches!(
            msg,
            WM_CTLCOLORLISTBOX | WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC | WM_CTLCOLORBTN
        ) {
            let dc = HDC(wp.0 as *mut _);
            let skin = Skin::new(data & DARK != 0);
            let bg = if msg == WM_CTLCOLORBTN {
                skin.card
            } else {
                skin.field
            };
            SetTextColor(dc, skin.text);
            SetBkColor(dc, bg);
            SetDCBrushColor(dc, bg);
            return LRESULT(GetStockObject(DC_BRUSH).0 as isize);
        }
        if role == PARENT {
            if msg == WM_ERASEBKGND && data & BAR != 0 {
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                fill(HDC(wp.0 as *mut _), r, Skin::new(data & DARK != 0).card);
                return LRESULT(1);
            }
            return DefSubclassProc(hwnd, msg, wp, lp);
        }
        match msg {
            // Keep the native caret, scrolling and IME composition while editing.
            WM_ERASEBKGND | WM_PAINT | WM_PRINTCLIENT if role == FIELD && GetFocus() == hwnd => {
                return DefSubclassProc(hwnd, msg, wp, lp);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT | WM_PRINTCLIENT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = if msg == WM_PAINT {
                    BeginPaint(hwnd, &mut ps)
                } else {
                    HDC(wp.0 as *mut _)
                };
                let saved = SaveDC(dc);
                paint_child(hwnd, dc, role, data);
                let _ = RestoreDC(dc, saved);
                if msg == WM_PAINT {
                    let _ = EndPaint(hwnd, &ps);
                }
                return LRESULT(0);
            }
            WM_MOUSEMOVE if role != STATUS => {
                let mut track = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as _,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    ..Default::default()
                };
                let _ = TrackMouseEvent(&mut track);
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            WM_MOUSELEAVE | WM_KILLFOCUS | WM_SETFOCUS | WM_ENABLE | WM_LBUTTONDOWN
            | WM_LBUTTONUP | WM_KEYDOWN | WM_KEYUP | WM_SETTEXT | BM_SETCHECK | BM_SETSTATE
            | CB_SETCURSEL => {
                let result = DefSubclassProc(hwnd, msg, wp, lp);
                if IsWindow(Some(hwnd)).as_bool() {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                return result;
            }
            _ => {}
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}

fn stroke(dc: HDC, width: i32, color: COLORREF, points: [POINT; 3]) {
    unsafe {
        let pen = CreatePen(PS_SOLID, width.max(1), color);
        let old = SelectObject(dc, HGDIOBJ(pen.0));
        let _ = Polyline(dc, &points);
        SelectObject(dc, old);
        let _ = DeleteObject(HGDIOBJ(pen.0));
    }
}

fn paint_child(hwnd: HWND, dc: HDC, role: usize, data: usize) {
    let skin = Skin::new(data & DARK != 0);
    let primary = data & PRIMARY != 0;
    let d = |i: i32| (i * (data >> 8) as i32 + 48) / 96;
    let mut r = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut r);
        let mut pt = POINT::default();
        let hover = GetCursorPos(&mut pt).is_ok()
            && ScreenToClient(hwnd, &mut pt).as_bool()
            && PtInRect(&r, pt).as_bool();
        let focused = GetFocus() == hwnd;
        let enabled = IsWindowEnabled(hwnd).as_bool();
        let font = HFONT(SendMessageW(hwnd, WM_GETFONT, None, None).0 as *mut _);
        let bg = if role == FIELD {
            skin.field
        } else if (role == STATUS && data & BAR == 0) || data & FOOTER != 0 {
            skin.bg
        } else {
            skin.card
        };
        fill(dc, r, bg);
        let ink = if enabled { skin.text } else { skin.muted };
        let edge = if focused || hover {
            skin.tint
        } else {
            skin.line
        };
        let cy = r.bottom / 2;
        if role == HEADER {
            // Only the report view in the table editor uses a header. Preserve the
            // native divider hit testing, scrolling and drag-to-resize behaviour.
            fill(dc, r, skin.hover);
            let columns = SendMessageW(hwnd, HDM_GETITEMCOUNT, None, None).0.max(0);
            for i in 0..columns {
                let mut cell = RECT::default();
                if SendMessageW(
                    hwnd,
                    HDM_GETITEMRECT,
                    Some(WPARAM(i as usize)),
                    Some(LPARAM((&raw mut cell) as isize)),
                )
                .0 == 0
                {
                    continue;
                }
                if cell.right < 0 {
                    continue;
                }
                if cell.left >= r.right {
                    break;
                }
                let title = if i == 0 {
                    "行".to_owned()
                } else {
                    format!("列 {i}")
                };
                fill(
                    dc,
                    RECT {
                        left: cell.right - 1,
                        ..cell
                    },
                    skin.line,
                );
                cell.left += d(5);
                label(dc, cell, font, skin.text, &title, DT_LEFT);
            }
            return;
        }
        if role == SLIDER {
            let mut thumb = RECT::default();
            SendMessageW(
                hwnd,
                TBM_GETTHUMBRECT,
                None,
                Some(LPARAM((&raw mut thumb) as isize)),
            );
            let x = (thumb.left + thumb.right) / 2;
            let bar = RECT {
                left: d(5),
                right: r.right - d(5),
                top: cy - d(2),
                bottom: cy + d(2),
            };
            round(dc, bar, d(2), skin.line, skin.line);
            round(
                dc,
                RECT {
                    right: x.max(bar.left),
                    ..bar
                },
                d(2),
                skin.accent,
                skin.accent,
            );
            let radius = d(if hover || focused { 8 } else { 7 }).min(cy);
            let knob = RECT {
                left: x - radius,
                top: cy - radius,
                right: x + radius,
                bottom: cy + radius,
            };
            round(dc, knob, radius, skin.accent, skin.accent);
            round(dc, inset(knob, d(4)), radius, rgb(0xffffff), rgb(0xffffff));
            return;
        }
        let mut buf = [0u16; 1024];
        let n = GetWindowTextW(hwnd, &mut buf).max(0) as usize;
        let text = String::from_utf16_lossy(&buf[..n]);
        match role {
            FIELD => {
                let mut line = RECT::default();
                SendMessageW(
                    hwnd,
                    0x00B2, /* EM_GETRECT */
                    None,
                    Some(LPARAM((&raw mut line) as isize)),
                );
                if line.bottom <= line.top {
                    line = r;
                }
                label(dc, line, font, ink, &text, DT_LEFT);
            }
            BUTTON => {
                let down = SendMessageW(hwnd, BM_GETSTATE, None, None).0 as u32 & BST_PUSHED != 0;
                let (face, border, fg) = if primary && enabled {
                    let blue = if down {
                        rgb(0x1848ac)
                    } else if hover {
                        rgb(0x3279ef)
                    } else {
                        skin.accent
                    };
                    (blue, blue, rgb(0xffffff))
                } else {
                    (
                        if hover || down { skin.hover } else { skin.card },
                        edge,
                        ink,
                    )
                };
                round(dc, r, d(7), face, border);
                if focused {
                    round(
                        dc,
                        inset(r, d(2)),
                        d(5),
                        face,
                        if primary { fg } else { skin.tint },
                    );
                }
                label(dc, inset(r, d(2)), font, fg, &text, DT_CENTER);
            }
            COMBO => {
                round(
                    dc,
                    r,
                    d(7),
                    if hover { skin.hover } else { skin.field },
                    edge,
                );
                let x = r.right - d(14);
                stroke(
                    dc,
                    d(2),
                    skin.muted,
                    [
                        POINT {
                            x: x - d(4),
                            y: cy - d(2),
                        },
                        POINT { x, y: cy + d(2) },
                        POINT {
                            x: x + d(4),
                            y: cy - d(2),
                        },
                    ],
                );
                r.left += d(9);
                r.right -= d(24);
                label(dc, r, font, ink, &text, DT_LEFT);
            }
            CHECK => {
                let checked = SendMessageW(hwnd, BM_GETCHECK, None, None).0 == 1;
                let x = d(9);
                let tick = RECT {
                    left: d(1),
                    top: cy - d(8),
                    right: d(17),
                    bottom: cy + d(8),
                };
                if focused {
                    round(dc, r, d(5), skin.hover, skin.tint);
                }
                if checked {
                    round(dc, tick, d(4), skin.accent, skin.accent);
                    stroke(
                        dc,
                        d(2),
                        rgb(0xffffff),
                        [
                            POINT { x: x - d(4), y: cy },
                            POINT {
                                x: x - d(1),
                                y: cy + d(3),
                            },
                            POINT {
                                x: x + d(5),
                                y: cy - d(3),
                            },
                        ],
                    );
                } else {
                    round(
                        dc,
                        tick,
                        d(4),
                        skin.field,
                        if hover { edge } else { skin.muted },
                    );
                }
                r.left += d(24);
                label(dc, r, font, ink, &text, DT_LEFT);
            }
            _ => {
                let mut status = text.as_str();
                // Narrow footers keep the size / playback position before optional details.
                if data & BAR == 0 {
                    let old = SelectObject(dc, HGDIOBJ(font.0));
                    while let Some((shorter, _)) = status
                        .rsplit_once("    ·    ")
                        .or_else(|| status.rsplit_once("  |  "))
                    {
                        let mut extent = windows::Win32::Foundation::SIZE::default();
                        let s: Vec<_> = status.encode_utf16().collect();
                        if GetTextExtentPoint32W(dc, &s, &mut extent).as_bool()
                            && extent.cx <= r.right
                        {
                            break;
                        }
                        status = shorter;
                    }
                    SelectObject(dc, old);
                }
                label(
                    dc,
                    r,
                    font,
                    if primary { skin.tint } else { skin.muted },
                    status,
                    DT_LEFT,
                )
            }
        }
    }
}
