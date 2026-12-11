use super::ui::Screen;
use super::{Bitmap, Region};
use crate::{
    core::display_geometry::Rect,
    platform::windows::{native, util},
};
use gpui::Window;
use std::{ffi::c_void, ptr};
use windows::{
    Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Storage::Streams::DataWriter,
    Win32::{
        Foundation::POINT,
        Graphics::Gdi::*,
        System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED},
        UI::{
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            Input::KeyboardAndMouse::GetAsyncKeyState,
            WindowsAndMessaging::*,
        },
    },
};

pub fn permission() -> bool {
    native::DESKTOP_ACTIVE.load(std::sync::atomic::Ordering::Acquire)
}
pub fn request_permission() {}
pub fn cursor() -> [f64; 2] {
    util::cursor().map(f64::from)
}
pub fn mouse_pressed() -> bool {
    unsafe { GetAsyncKeyState(1) < 0 }
}

pub fn screen() -> Option<Screen> {
    let [x, y] = util::cursor();
    unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONULL);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if monitor.is_invalid() || !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
        }
        let mut x = 96;
        let mut y = 96;
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y);
        let b = info.rcMonitor;
        Some(Screen {
            rect: Rect {
                x: b.left.into(),
                y: b.top.into(),
                w: (b.right - b.left).into(),
                h: (b.bottom - b.top).into(),
            },
            id: 0,
            scale: f64::from(x) / 96.,
            pixels_per_unit: [1., 1.],
        })
    }
}

pub fn place(window: &mut Window, bounds: Rect, overlay: bool) -> Result<(), String> {
    if !overlay {
        let anchor = crate::core::protocol::Rect {
            x: bounds.x,
            y: bounds.y,
            width: 1.,
            height: 0.,
        };
        return native::show_popup(window, anchor, [bounds.w, bounds.h])
            .map(|_| ())
            .map_err(|_| "无法显示截图结果".into());
    }
    let h = native::hwnd(window).map_err(|_| "无法打开截图窗口")?;
    unsafe {
        SetWindowLongPtrW(h, GWL_STYLE, WS_POPUP.0 as isize);
        SetWindowPos(
            h,
            Some(HWND_TOPMOST),
            bounds.x as i32,
            bounds.y as i32,
            bounds.w as i32,
            bounds.h as i32,
            SWP_SHOWWINDOW | SWP_FRAMECHANGED,
        )
        .map_err(|_| "无法显示截图遮罩")?;
        let _ = SetForegroundWindow(h);
    }
    Ok(())
}

pub fn card_position(window: &Window) -> Option<[f64; 2]> {
    let h = native::hwnd(window).ok()?;
    let mut rect = windows::Win32::Foundation::RECT::default();
    unsafe {
        GetWindowRect(h, &mut rect).ok()?;
    }
    Some([rect.left.into(), rect.top.into()])
}
pub fn work_area([x, y]: [f64; 2]) -> Option<Rect> {
    let area = util::work_area([x as i32, y as i32]);
    Some(Rect {
        x: area.x,
        y: area.y,
        w: area.width,
        h: area.height,
    })
}
pub fn move_card(window: &mut Window, x: f64, y: f64) {
    let _ = native::move_popup(window, x as i32, y as i32);
}
pub fn focus_editor(window: &Window) {
    if let Ok(h) = native::hwnd(window) {
        unsafe {
            // Keep the no-activate style for ordinary clicks; editing opts in to focus.
            let _ = SetForegroundWindow(h);
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(h));
        }
    }
}

struct ScreenDc(HDC);
impl Drop for ScreenDc {
    fn drop(&mut self) {
        unsafe {
            ReleaseDC(None, self.0);
        }
    }
}

struct MemoryDc(HDC);
impl Drop for MemoryDc {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.0);
        }
    }
}

struct SelectedBitmap(HDC, HGDIOBJ, HBITMAP);
impl Drop for SelectedBitmap {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.0, self.1);
            let _ = DeleteObject(self.2.into());
        }
    }
}

pub fn capture(region: Region) -> Result<Bitmap, String> {
    let (x, y) = (region.x as i32, region.y as i32);
    let width = region.width as i32;
    let height = region.height as i32;
    unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONULL);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if monitor.is_invalid()
            || !GetMonitorInfoW(monitor, &mut info).as_bool()
            || x.saturating_add(width) > info.rcMonitor.right
            || y.saturating_add(height) > info.rcMonitor.bottom
        {
            return Err("显示器已变化，请重新框选".into());
        }
        let screen = GetDC(None);
        if screen.is_invalid() {
            return Err("无法读取当前桌面".into());
        }
        let screen = ScreenDc(screen);
        let memory = CreateCompatibleDC(Some(screen.0));
        if memory.is_invalid() {
            return Err("无法建立截图缓冲区".into());
        }
        let memory = MemoryDc(memory);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut data: *mut c_void = ptr::null_mut();
        let dib = CreateDIBSection(Some(screen.0), &info, DIB_RGB_COLORS, &mut data, None, 0)
            .map_err(|_| "无法建立截图缓冲区")?;
        let previous = SelectObject(memory.0, dib.into());
        if previous.is_invalid() {
            let _ = DeleteObject(dib.into());
            return Err("无法建立截图缓冲区".into());
        }
        let _selected = SelectedBitmap(memory.0, previous, dib);
        BitBlt(
            memory.0,
            0,
            0,
            width,
            height,
            Some(screen.0),
            x,
            y,
            SRCCOPY | CAPTUREBLT,
        )
        .map_err(|_| "当前桌面无法截图")?;
        let _ = GdiFlush();
        if data.is_null() {
            return Err("截图缓冲区不可用".into());
        }
        let mut bitmap = Bitmap::new(width as u32, height as u32)?;
        let len = bitmap.pixels.len();
        bitmap
            .pixels
            .copy_from_slice(std::slice::from_raw_parts(data.cast(), len));
        Ok(bitmap)
    }
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe {
            RoUninitialize();
        }
    }
}

pub fn recognize(bitmap: &Bitmap) -> Result<String, String> {
    unsafe {
        RoInitialize(RO_INIT_MULTITHREADED).map_err(|_| "系统文字识别不可用")?;
    }
    let _apartment = Apartment;
    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .map_err(|_| "系统 OCR 不可用，请检查 Windows 文字识别语言包")?;
    let writer = DataWriter::new().map_err(|_| "无法建立识别缓冲区")?;
    writer
        .WriteBytes(&bitmap.pixels)
        .map_err(|_| "无法读取截图数据")?;
    let buffer = writer.DetachBuffer().map_err(|_| "无法读取截图数据")?;
    let image = SoftwareBitmap::CreateWithAlpha(
        BitmapPixelFormat::Bgra8,
        bitmap.width as i32,
        bitmap.height as i32,
        BitmapAlphaMode::Ignore,
    )
    .map_err(|_| "无法转换截图数据")?;
    image
        .CopyFromBuffer(&buffer)
        .map_err(|_| "无法转换截图数据")?;
    let result = engine
        .RecognizeAsync(&image)
        .and_then(|task| task.get())
        .map_err(|_| "系统文字识别失败，请检查 Windows 文字识别语言包")?;
    let lines = result.Lines().map_err(|_| "无法读取识别结果")?;
    let count = lines.Size().map_err(|_| "无法读取识别结果")?;
    let mut text = String::new();
    for index in 0..count {
        let line = lines
            .GetAt(index)
            .and_then(|line| line.Text())
            .map_err(|_| "无法读取识别结果")?
            .to_string_lossy();
        if text.len() + line.len() + 1 > super::MAX_TEXT {
            return Err("识别文字过多，请缩小选区".into());
        }
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&line);
    }
    Ok(text)
}
