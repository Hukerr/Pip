//! This integration test runs in its own process because a window station
//! (and therefore its clipboard) is process-wide.

use app_shell::clipboard::{
    ClipboardSnapshot, append_clipboard_png_and_hdrop_if_current, encode_png_bytes_fast,
    read_clipboard_files, write_bgra_dibv5_to_clipboard_fast, write_dibv5_to_clipboard_fast,
    write_image_to_clipboard,
};
use core_types::config::ClipboardImageFileMode;
use core_types::{BgraFrame, RgbaColor, RgbaFrame};
use windows::Win32::Foundation::{GENERIC_ALL, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, CountClipboardFormats, EmptyClipboard, GetClipboardData,
    GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW,
};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Ole::{CF_BITMAP, CF_DIB, CF_DIBV5, CF_HDROP};
use windows::Win32::System::StationsAndDesktops::{
    CreateDesktopW, CreateWindowStationW, GetProcessWindowStation, GetUserObjectInformationW,
    SetProcessWindowStation, SetThreadDesktop, UOI_FLAGS, USEROBJECTFLAGS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, WS_POPUP, WSF_VISIBLE,
};
use windows::core::w;

struct IsolatedClipboard {
    owner: HWND,
}

impl IsolatedClipboard {
    fn new() -> windows::core::Result<Self> {
        unsafe {
            let station = CreateWindowStationW(None, 0, GENERIC_ALL.0, None)?;
            SetProcessWindowStation(station)?;
            let mut flags = USEROBJECTFLAGS::default();
            GetUserObjectInformationW(
                HANDLE(GetProcessWindowStation()?.0),
                UOI_FLAGS,
                Some(std::ptr::from_mut(&mut flags).cast()),
                std::mem::size_of_val(&flags) as u32,
                None,
            )?;
            assert_eq!(
                flags.dwFlags & WSF_VISIBLE as u32,
                0,
                "interactive clipboard"
            );
            let desktop = CreateDesktopW(
                w!("PipClipboardTest"),
                None,
                None,
                Default::default(),
                GENERIC_ALL.0,
                None,
            )?;
            SetThreadDesktop(desktop)?;
            let owner = CreateWindowExW(
                Default::default(),
                w!("STATIC"),
                w!("PipClipboardTest"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            )?;
            assert_eq!(
                CountClipboardFormats(),
                0,
                "noninteractive clipboard in use"
            );
            Ok(Self { owner })
        }
    }
}

impl Drop for IsolatedClipboard {
    fn drop(&mut self) {
        unsafe {
            if OpenClipboard(Some(self.owner)).is_ok() {
                let _ = EmptyClipboard();
                let _ = CloseClipboard();
            }
            let _ = DestroyWindow(self.owner);
        }
    }
}

fn read_bytes(format: u32) -> Vec<u8> {
    unsafe {
        OpenClipboard(None).unwrap();
        let memory = HGLOBAL(GetClipboardData(format).unwrap().0);
        let ptr = GlobalLock(memory);
        assert!(!ptr.is_null());
        let bytes = std::slice::from_raw_parts(ptr.cast::<u8>(), GlobalSize(memory)).to_vec();
        let _ = GlobalUnlock(memory);
        CloseClipboard().unwrap();
        bytes
    }
}

#[test]
fn immediate_bitmap_and_background_png_survive_close_and_respect_new_copies() {
    let station = IsolatedClipboard::new().unwrap();
    let owner = Some(station.owner);
    let png = unsafe { RegisterClipboardFormatW(w!("PNG")) };
    let frame = BgraFrame::from_vec(
        3,
        2,
        16,
        vec![
            10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 1, 2, 3, 4, 7, 8, 9, 255, 5, 6, 7,
            0, 0, 0, 255, 128, 1, 2, 3, 4,
        ],
    )
    .unwrap();
    let seq = write_bgra_dibv5_to_clipboard_fast(&frame, owner).unwrap();
    assert_eq!(seq, unsafe { GetClipboardSequenceNumber() });
    let dib = read_bytes(CF_DIB.0.into());
    assert_eq!(
        &dib[..20],
        &[40, 0, 0, 0, 3, 0, 0, 0, 2, 0, 0, 0, 1, 0, 24, 0, 0, 0, 0, 0]
    );
    assert_eq!(
        &dib[40..52],
        &[7, 8, 9, 255, 255, 255, 127, 127, 255, 0, 0, 0]
    );
    assert_eq!(&dib[52..64], &[10, 20, 30, 40, 50, 60, 70, 80, 90, 0, 0, 0]);
    let v5 = read_bytes(CF_DIBV5.0.into());
    assert_eq!(&v5[124..136], &frame.data[..12]);
    assert_eq!(&v5[136..148], &frame.data[16..28]);
    unsafe {
        OpenClipboard(None).unwrap();
        GetClipboardData(CF_BITMAP.0.into()).unwrap();
        CloseClipboard().unwrap();
    }

    let bytes = encode_png_bytes_fast(&frame.to_rgba()).unwrap();
    let raw = station.owner.0 as isize;
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let owner = Some(HWND(raw as *mut _));
            assert!(append_clipboard_png_and_hdrop_if_current(
                seq, owner, &bytes, None
            ));
        });
    });
    assert!(read_bytes(png).starts_with(&bytes));
    assert_eq!(read_bytes(CF_DIB.0.into()), dib);
    let saved = ClipboardSnapshot::capture();

    let mut scaled = RgbaFrame::new_solid(6, 4, RgbaColor::BRAND_BLUE);
    scaled.dpi_scale = 2.0;
    let (image, old_seq) = write_dibv5_to_clipboard_fast(&scaled, Some(100), owner).unwrap();
    assert_eq!((image.width, image.height), (3, 2));
    assert_eq!(
        &read_bytes(CF_DIB.0.into())[4..12],
        &[3, 0, 0, 0, 2, 0, 0, 0]
    );
    let new_seq = write_bgra_dibv5_to_clipboard_fast(&frame, owner).unwrap();
    assert_ne!(old_seq, new_seq);
    assert!(!append_clipboard_png_and_hdrop_if_current(
        old_seq, owner, &bytes, None
    ));
    assert!(!append_clipboard_png_and_hdrop_if_current(
        new_seq, None, &bytes, None
    ));
    assert!(unsafe { IsClipboardFormatAvailable(png) }.is_err());
    let file = std::env::temp_dir().join("Pip 图片.png");
    assert!(append_clipboard_png_and_hdrop_if_current(
        new_seq,
        owner,
        &bytes,
        Some(file.clone())
    ));
    assert_eq!(read_clipboard_files(), Some(vec![file]));
    assert_eq!(read_bytes(CF_DIB.0.into()), dib);

    write_image_to_clipboard(
        &image,
        ClipboardImageFileMode::Disabled,
        None,
        &std::env::temp_dir(),
    )
    .unwrap();
    assert!(read_bytes(png).starts_with(&encode_png_bytes_fast(&image).unwrap()));
    assert_eq!(&read_bytes(CF_DIB.0.into())[12..16], &[1, 0, 24, 0]);
    assert!(unsafe { IsClipboardFormatAvailable(CF_HDROP.0.into()) }.is_err());
    saved.restore();
    assert_eq!(read_bytes(CF_DIB.0.into()), dib);
    assert_eq!(read_bytes(CF_DIBV5.0.into()), v5);
    assert!(read_bytes(png).starts_with(&bytes));
}
