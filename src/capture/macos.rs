use super::ui::Screen;
use super::{Bitmap, Region};
use crate::core::display_geometry::Rect;
use block::ConcreteBlock;
use core_foundation::{
    base::{CFRelease, CFRetain},
    string::CFStringRef,
};
use core_graphics::{
    color_space::CGColorSpace,
    context::CGContext,
    data_provider::CGDataProvider,
    display::CGDisplay,
    geometry::{CGPoint, CGRect, CGSize},
    image::CGImage,
};
use foreign_types::ForeignType;
use gpui::Window;
use objc::{class, msg_send, rc::StrongPtr, runtime::Object, sel, sel_impl};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::atomic::{AtomicBool, Ordering};
use std::{ffi::c_void, ptr, sync::mpsc};

const BGRA: u32 = (2 << 12) | 6; // 32-bit little endian, no alpha, skip first

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
    fn CGDisplayBounds(display: u32) -> CGRect;
    fn CGDisplayCreateImageForRect(display: u32, rect: CGRect) -> *mut c_void;
}
#[link(name = "Vision", kind = "framework")]
extern "C" {}
extern "C" {
    fn dlopen(path: *const i8, mode: i32) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> i32;
}

pub fn permission() -> bool {
    unsafe { CGPreflightScreenCaptureAccess() }
}
pub fn request_permission() {
    if !unsafe { CGRequestScreenCaptureAccess() } {
        objc::rc::autoreleasepool(|| unsafe {
            let link: *mut Object = msg_send![class!(NSString),stringWithUTF8String:
                c"x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture".as_ptr()];
            let url: *mut Object = msg_send![class!(NSURL),URLWithString:link];
            let workspace: *mut Object = msg_send![class!(NSWorkspace), sharedWorkspace];
            let _: objc::runtime::BOOL = msg_send![workspace,openURL:url];
        });
    }
}

pub fn cursor() -> [f64; 2] {
    use core_graphics::event::CGEvent;
    use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
    CGEventSource::new(CGEventSourceStateID::CombinedSessionState)
        .and_then(CGEvent::new)
        .map(|event| {
            let p = event.location();
            [p.x, p.y]
        })
        .unwrap_or([0., 0.])
}

pub fn screen() -> Option<Screen> {
    let [x, y] = cursor();
    CGDisplay::active_displays()
        .ok()?
        .into_iter()
        .find_map(|id| {
            let b = CGDisplay::new(id).bounds();
            (x >= b.origin.x
                && y >= b.origin.y
                && x < b.origin.x + b.size.width
                && y < b.origin.y + b.size.height)
                .then_some(Screen {
                    rect: Rect {
                        x: b.origin.x,
                        y: b.origin.y,
                        w: b.size.width,
                        h: b.size.height,
                    },
                    id,
                    scale: 1.,
                    pixels_per_unit: backing_scale(id, b),
                })
        })
}

fn backing_scale(id: u32, bounds: CGRect) -> [f64; 2] {
    let display = CGDisplay::new(id);
    // CGDisplayPixelsWide/High can report the logical size for HiDPI modes.
    // The current mode exposes the backing raster used for screen capture.
    let (width, height) = display
        .display_mode()
        .map(|mode| (mode.pixel_width(), mode.pixel_height()))
        .filter(|&(width, height)| width > 0 && height > 0)
        .unwrap_or_else(|| (display.pixels_wide(), display.pixels_high()));
    [
        width as f64 / bounds.size.width,
        height as f64 / bounds.size.height,
    ]
    .map(|scale| {
        if scale.is_finite() && scale > 0. {
            scale
        } else {
            1.
        }
    })
}

unsafe fn appkit_window(window: &Window) -> Option<*mut Object> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    if let RawWindowHandle::AppKit(handle) = handle.as_raw() {
        return Some(unsafe { msg_send![handle.ns_view.as_ptr() as *mut Object, window] });
    }
    None
}

#[cfg(feature = "test-fixtures")]
pub fn fixture_drag(
    window: &Window,
    start: gpui::Point<gpui::Pixels>,
    end: gpui::Point<gpui::Pixels>,
) -> impl FnOnce() {
    use cocoa::foundation::NSPoint;
    let height = f64::from(f32::from(window.viewport_size().height));
    let handle = HasWindowHandle::window_handle(window).unwrap();
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        unreachable!()
    };
    let view = unsafe { StrongPtr::retain(appkit.ns_view.as_ptr().cast::<Object>()) };
    let native = unsafe { appkit_window(window).unwrap() };
    let number: isize = unsafe { msg_send![native, windowNumber] };
    move || {
        objc::rc::autoreleasepool(|| unsafe {
            for (kind, position, selector) in [
                (1usize, start, sel!(mouseDown:)),
                (6usize, end, sel!(mouseDragged:)),
                (2usize, end, sel!(mouseUp:)),
            ] {
                let point = NSPoint::new(
                    f64::from(f32::from(position.x)),
                    height - f64::from(f32::from(position.y)),
                );
                let event: *mut Object = msg_send![class!(NSEvent),
                    mouseEventWithType:kind location:point modifierFlags:0usize timestamp:0f64
                    windowNumber:number context:ptr::null::<Object>() eventNumber:0isize
                    clickCount:1isize pressure:1f32];
                let _: () = objc::msg_send![*view, performSelector:selector withObject:event];
            }
        });
    }
}

pub fn place(window: &mut Window, bounds: Rect, overlay: bool) -> Result<(), String> {
    use core_graphics::display::CGDisplay;
    unsafe {
        let native = appkit_window(window).ok_or("无法打开截图窗口")?;
        let height = CGDisplay::main().bounds().size.height;
        let frame = CGRect::new(
            &CGPoint::new(bounds.x, height - bounds.y - bounds.h),
            &CGSize::new(bounds.w, bounds.h),
        );
        let _: () = msg_send![native, setFrame:frame display:objc::runtime::YES];
        if overlay {
            let _: () = msg_send![native, makeKeyAndOrderFront:ptr::null::<Object>()];
        } else {
            let _: () = msg_send![native, orderFrontRegardless];
        }
    }
    Ok(())
}

pub fn card_position(window: &Window) -> Option<[f64; 2]> {
    unsafe {
        let native = appkit_window(window)?;
        let frame: CGRect = msg_send![native, frame];
        Some([
            frame.origin.x,
            core_graphics::display::CGDisplay::main()
                .bounds()
                .size
                .height
                - frame.origin.y
                - frame.size.height,
        ])
    }
}

pub fn work_area(at: [f64; 2]) -> Option<Rect> {
    objc::rc::autoreleasepool(|| unsafe {
        let primary_height = CGDisplay::main().bounds().size.height;
        let screens: *mut Object = msg_send![class!(NSScreen), screens];
        let count: usize = msg_send![screens, count];
        let in_screen_coordinates = |frame: CGRect| Rect {
            x: frame.origin.x,
            y: primary_height - frame.origin.y - frame.size.height,
            w: frame.size.width,
            h: frame.size.height,
        };
        let frames: Vec<_> = (0..count)
            .map(|index| {
                let screen: *mut Object = msg_send![screens, objectAtIndex:index];
                in_screen_coordinates(msg_send![screen, frame])
            })
            .collect();
        let anchor = Rect {
            x: at[0],
            y: at[1],
            w: 0.,
            h: 0.,
        };
        let index = crate::core::display_geometry::screen_for(&frames, anchor)?;
        let screen: *mut Object = msg_send![screens, objectAtIndex:index];
        Some(in_screen_coordinates(msg_send![screen, visibleFrame]))
    })
}

pub fn move_card(window: &mut Window, x: f64, y: f64) {
    use cocoa::foundation::NSPoint;
    if let Some(native) = unsafe { appkit_window(window) } {
        let frame: CGRect = unsafe { msg_send![native, frame] };
        let h = core_graphics::display::CGDisplay::main()
            .bounds()
            .size
            .height;
        let _: () =
            unsafe { msg_send![native, setFrameOrigin:NSPoint::new(x, h-y-frame.size.height)] };
    }
}

pub fn focus_editor(window: &Window) {
    unsafe {
        if let Some(native) = appkit_window(window) {
            let _: () = msg_send![native, makeKeyWindow];
        }
    }
}

pub fn mouse_pressed() -> bool {
    let pressed: usize = unsafe { msg_send![class!(NSEvent), pressedMouseButtons] };
    pressed & 1 != 0
}

static HOTKEY: AtomicBool = AtomicBool::new(false);
const KEYBOARD_EVENT_CLASS: u32 = u32::from_be_bytes(*b"keyb");
const HOTKEY_PRESSED: u32 = 5; // Carbon kEventHotKeyPressed
const HOTKEY_EXCLUSIVE: u32 = 1; // Carbon kEventHotKeyExclusive
type EventRef = *mut c_void;
#[repr(C)]
struct EventType {
    class: u32,
    kind: u32,
}
#[repr(C)]
struct HotKeyId {
    signature: u32,
    id: u32,
}
#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn GetApplicationEventTarget() -> EventRef;
    fn InstallEventHandler(
        target: EventRef,
        handler: extern "C" fn(EventRef, EventRef, EventRef) -> i32,
        count: u32,
        types: *const EventType,
        context: EventRef,
        out: *mut EventRef,
    ) -> i32;
    fn RemoveEventHandler(handler: EventRef) -> i32;
    fn RegisterEventHotKey(
        key: u32,
        modifiers: u32,
        id: HotKeyId,
        target: EventRef,
        options: u32,
        out: *mut EventRef,
    ) -> i32;
    fn UnregisterEventHotKey(key: EventRef) -> i32;
    fn GetEventParameter(
        event: EventRef,
        name: u32,
        kind: u32,
        actual: *mut u32,
        size: usize,
        used: *mut usize,
        data: EventRef,
    ) -> i32;
}
extern "C" fn hotkey_handler(_: EventRef, event: EventRef, _: EventRef) -> i32 {
    let mut id = HotKeyId {
        signature: 0,
        id: 0,
    };
    let status = unsafe {
        GetEventParameter(
            event,
            u32::from_be_bytes(*b"----"),
            u32::from_be_bytes(*b"hkid"),
            ptr::null_mut(),
            std::mem::size_of::<HotKeyId>(),
            ptr::null_mut(),
            (&mut id as *mut HotKeyId).cast(),
        )
    };
    if status == 0 && id.signature == u32::from_be_bytes(*b"beek") && id.id == 2 {
        HOTKEY.store(true, Ordering::Release);
        0
    } else {
        -9874
    }
}
pub struct Shortcut {
    handler: EventRef,
    key: EventRef,
    label: String,
}
impl Shortcut {
    const ANSI: [u32; 26] = [
        0, 11, 8, 2, 14, 3, 5, 4, 34, 38, 40, 37, 46, 45, 31, 35, 12, 15, 1, 17, 32, 9, 13, 7, 16,
        6,
    ];

    pub fn parse(text: &str) -> Option<(u32, u32)> {
        let mut mods = 0;
        let mut key = None;
        for part in text.split('+') {
            match part.trim().to_ascii_lowercase().as_str() {
                "cmd" | "command" => mods |= 1 << 8,
                "shift" => mods |= 1 << 9,
                "alt" | "option" => mods |= 1 << 11,
                "ctrl" | "control" => mods |= 1 << 12,
                c if c.len() == 1 && key.is_none() => {
                    let index = c.as_bytes()[0].wrapping_sub(b'a') as usize;
                    key = Self::ANSI.get(index).copied();
                    key?;
                }
                _ => return None,
            }
        }
        key.filter(|_| mods != 0).map(|key| (key, mods))
    }
    pub fn install(chord: &str) -> Option<Self> {
        let (key, modifiers) = Self::parse(chord)?;
        let mut installed = Self {
            handler: ptr::null_mut(),
            key: ptr::null_mut(),
            label: Self::format_label(key, modifiers),
        };
        unsafe {
            let target = GetApplicationEventTarget();
            let kind = EventType {
                class: KEYBOARD_EVENT_CLASS,
                kind: HOTKEY_PRESSED,
            };
            let status = InstallEventHandler(
                target,
                hotkey_handler,
                1,
                &kind,
                ptr::null_mut(),
                &mut installed.handler,
            );
            if status != 0 {
                eprintln!("[beek] 截图快捷键事件注册失败（Carbon {status}）");
                return None;
            }
            let status = RegisterEventHotKey(
                key,
                modifiers,
                HotKeyId {
                    signature: u32::from_be_bytes(*b"beek"),
                    id: 2,
                },
                target,
                HOTKEY_EXCLUSIVE,
                &mut installed.key,
            );
            if status != 0 {
                eprintln!("[beek] 截图快捷键 {chord} 注册失败（Carbon {status}）");
                return None;
            }
        }
        eprintln!("[beek] 截图快捷键 {chord} 已注册");
        Some(installed)
    }

    fn format_label(key: u32, modifiers: u32) -> String {
        let mut label = String::new();
        for (mask, symbol) in [(1 << 12, '⌃'), (1 << 11, '⌥'), (1 << 9, '⇧'), (1 << 8, '⌘')]
        {
            if modifiers & mask != 0 {
                label.push(symbol);
            }
        }
        let index = Self::ANSI.iter().position(|&code| code == key).unwrap();
        label.push(char::from(b'A' + index as u8));
        label
    }

    pub fn menu_label(&self) -> &str {
        &self.label
    }
    pub fn take() -> bool {
        HOTKEY.swap(false, Ordering::AcqRel)
    }
}
impl Drop for Shortcut {
    fn drop(&mut self) {
        unsafe {
            if !self.key.is_null() {
                UnregisterEventHotKey(self.key);
            }
            if !self.handler.is_null() {
                RemoveEventHandler(self.handler);
            }
        }
    }
}

struct Framework(*mut c_void);
impl Drop for Framework {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                dlclose(self.0);
            }
        }
    }
}

unsafe fn image_reply(
    request: impl FnOnce(&block::Block<(*mut c_void, *mut Object), ()>),
) -> *mut c_void {
    let (tx, rx) = mpsc::sync_channel(1);
    let completion = ConcreteBlock::new(move |image: *mut c_void, _: *mut Object| {
        if !image.is_null() {
            unsafe {
                CFRetain(image.cast());
            }
        }
        if tx.send(image as usize).is_err() && !image.is_null() {
            unsafe {
                CFRelease(image.cast());
            }
        }
    })
    .copy();
    request(&completion);
    rx.recv().unwrap_or(0) as *mut c_void
}

unsafe fn filtered_capture(
    manager: &objc::runtime::Class,
    id: u32,
    rect: CGRect,
    w: u32,
    h: u32,
) -> *mut c_void {
    let (tx, rx) = mpsc::sync_channel(1);
    let completion = ConcreteBlock::new(move |content: *mut Object, _: *mut Object| {
        let owned: *mut Object = unsafe { msg_send![content, retain] };
        if tx.send(owned as usize).is_err() {
            let _: () = unsafe { msg_send![owned, release] };
        }
    })
    .copy();
    unsafe {
        let _: () = msg_send![class!(SCShareableContent),
            getShareableContentExcludingDesktopWindows:objc::runtime::NO
            onScreenWindowsOnly:objc::runtime::YES completionHandler:&*completion];
        let content = StrongPtr::new(rx.recv().unwrap_or(0) as *mut Object);
        if (*content).is_null() {
            return ptr::null_mut();
        }
        let displays: *mut Object = msg_send![*content, displays];
        let count: usize = msg_send![displays, count];
        for i in 0..count {
            let display: *mut Object = msg_send![displays,objectAtIndex:i];
            let display_id: u32 = msg_send![display, displayID];
            if display_id != id {
                continue;
            }
            let filter: *mut Object = msg_send![class!(SCContentFilter), alloc];
            let empty: *mut Object = msg_send![class!(NSArray), array];
            let filter: *mut Object =
                msg_send![filter,initWithDisplay:display excludingWindows:empty];
            let filter = StrongPtr::new(filter);
            if (*filter).is_null() {
                return ptr::null_mut();
            }
            let config: *mut Object = msg_send![class!(SCStreamConfiguration), new];
            let config = StrongPtr::new(config);
            let has_resolution: objc::runtime::BOOL =
                msg_send![*config, respondsToSelector:sel!(setCaptureResolution:)];
            if has_resolution != objc::runtime::NO {
                let _: () = msg_send![*config, setCaptureResolution:1isize]; // SCCaptureResolutionBest
            }
            let _: () = msg_send![*config,setSourceRect:rect];
            let _: () = msg_send![*config,setWidth:w as usize];
            let _: () = msg_send![*config,setHeight:h as usize];
            let _: () = msg_send![*config,setShowsCursor:objc::runtime::NO];
            return image_reply(|completion| {
                let _: () = msg_send![manager,captureImageWithFilter:*filter configuration:*config completionHandler:completion];
            });
        }
    }
    ptr::null_mut()
}

pub fn capture(region: Region) -> Result<Bitmap, String> {
    let bounds = unsafe { CGDisplayBounds(region.display) };
    let (x, y) = (region.x, region.y);
    let (w, h) = (region.width, region.height);
    if bounds.size.width <= 0.
        || bounds.size.height <= 0.
        || x < bounds.origin.x
        || y < bounds.origin.y
        || x + w > bounds.origin.x + bounds.size.width
        || y + h > bounds.origin.y + bounds.size.height
    {
        return Err("显示器已变化，请重新框选".into());
    }
    let [scale_x, scale_y] = backing_scale(region.display, bounds);
    let scaled_w = (w * scale_x).round() as u32;
    let scaled_h = (h * scale_y).round() as u32;
    super::byte_count(scaled_w, scaled_h).ok_or("选区太大，请缩小范围")?;
    objc::rc::autoreleasepool(|| unsafe {
        let _screen_capture_kit = Framework(dlopen(
            c"/System/Library/Frameworks/ScreenCaptureKit.framework/ScreenCaptureKit".as_ptr(),
            1 | 0x80, // RTLD_LAZY | RTLD_NODELETE, callbacks may still return through the framework.
        ));
        let local = CGRect::new(
            &CGPoint::new(x - bounds.origin.x, y - bounds.origin.y),
            &CGSize::new(w, h),
        );
        let image = if let Some(manager) = objc::runtime::Class::get("SCScreenshotManager") {
            // Capture in the selected display's coordinate space and request
            // its pixel resolution explicitly, including on Retina displays.
            let filtered = filtered_capture(manager, region.display, local, scaled_w, scaled_h);
            let modern: objc::runtime::BOOL =
                msg_send![manager, respondsToSelector:sel!(captureImageInRect:completionHandler:)];
            if filtered.is_null() && modern != objc::runtime::NO {
                let rect = CGRect::new(&CGPoint::new(x, y), &CGSize::new(w, h));
                image_reply(|completion| {
                    let _: () =
                        msg_send![manager, captureImageInRect:rect completionHandler:completion];
                })
            } else {
                filtered
            }
        } else {
            CGDisplayCreateImageForRect(region.display, local)
        };
        if image.is_null() {
            return Err("无法截取区域。请检查屏幕录制权限后重新框选".into());
        }
        let image = CGImage::from_ptr(image.cast());
        let mut bitmap = Bitmap::new(image.width() as u32, image.height() as u32)?;
        let context = CGContext::create_bitmap_context(
            Some(bitmap.pixels.as_mut_ptr().cast()),
            image.width(),
            image.height(),
            8,
            image.width() * 4,
            &CGColorSpace::create_device_rgb(),
            BGRA,
        );
        context.draw_image(
            CGRect::new(
                &CGPoint::new(0., 0.),
                &CGSize::new(image.width() as f64, image.height() as f64),
            ),
            &image,
        );
        drop(context);
        Ok(bitmap)
    })
}

pub fn recognize(bitmap: &Bitmap) -> Result<String, String> {
    let padded = ocr_margin(bitmap);
    let image = padded.as_ref().unwrap_or(bitmap);
    let multilingual = recognize_pass(image, true, false)?;
    if multilingual.lines().nth(1).is_some() {
        return Ok(multilingual);
    }
    // In a compact capture a bold line can be detected while smaller text is
    // missed. Retry the whole region at double scale without cropping it.
    if (45..=500).contains(&bitmap.height) && bitmap.width <= 1600 {
        if let Ok(enlarged) = recognize_pass(image, true, true) {
            if enlarged.lines().nth(1).is_some() {
                return Ok(enlarged);
            }
        }
    }
    if multilingual.chars().any(|c| matches!(c as u32, 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff | 0x20000..=0x323af)) {
        return Ok(multilingual);
    }
    // The fast Latin model can resolve glyphs in a short line, but can split
    // words or miss smaller body text when replacing a full accurate result.
    Ok(match recognize_pass(image, false, false) {
        Ok(latin)
            if !latin.trim().is_empty()
                && latin.chars().filter(|ch| !ch.is_whitespace()).count()
                    >= multilingual
                        .chars()
                        .filter(|ch| !ch.is_whitespace())
                        .count() =>
        {
            latin
        }
        _ => multilingual,
    })
}

fn ocr_margin(bitmap: &Bitmap) -> Option<Bitmap> {
    const MARGIN: u32 = 12;
    let width = bitmap.width + MARGIN * 2;
    let height = bitmap.height + MARGIN * 2;
    // Keep the extra allocation under 16 MiB. The worker still accepts
    // larger native captures and processes those without a margin.
    if width.checked_mul(height)? > 4 * 1024 * 1024 {
        return None;
    }
    let stride = bitmap.width as usize * 4;
    let edges = [
        &bitmap.pixels[..stride],
        &bitmap.pixels[bitmap.pixels.len() - stride..],
    ];
    let mut colors = std::collections::HashMap::<[u8; 3], usize>::new();
    for pixel in edges.into_iter().flat_map(|edge| edge.chunks_exact(4)) {
        *colors.entry([pixel[0], pixel[1], pixel[2]]).or_default() += 1;
    }
    let ([blue, green, red], _) = colors
        .into_iter()
        .max_by_key(|&(color, count)| (count, color))?;
    let mut padded = Bitmap::new(width, height).ok()?;
    for pixel in padded.pixels.chunks_exact_mut(4) {
        pixel.copy_from_slice(&[blue, green, red, 0]);
    }
    let dest_stride = width as usize * 4;
    let inset = MARGIN as usize;
    for (row, source) in bitmap.pixels.chunks_exact(stride).enumerate() {
        let offset = (row + inset) * dest_stride + inset * 4;
        padded.pixels[offset..offset + stride].copy_from_slice(source);
    }
    Some(padded)
}

#[cfg(test)]
#[test]
fn screenshot_shortcut_formats_in_macos_menu_order() {
    for (chord, expected) in [("Cmd+Alt+X", "⌥⌘X"), ("Shift+K+Control", "⌃⇧K")] {
        let (key, modifiers) = Shortcut::parse(chord).unwrap();
        assert_eq!(Shortcut::format_label(key, modifiers), expected);
    }
    assert!(Shortcut::parse("").is_none());
}

#[cfg(test)]
#[test]
fn ocr_margin_preserves_the_selected_pixels() {
    let mut bitmap = Bitmap::new(3, 2).unwrap();
    for pixel in bitmap.pixels.chunks_exact_mut(4) {
        pixel.copy_from_slice(&[36, 29, 20, 0]);
    }
    bitmap.pixels[16..20].copy_from_slice(&[255, 255, 255, 0]);
    let padded = ocr_margin(&bitmap).unwrap();
    let stride = padded.width as usize * 4;
    for (row, bytes) in padded.pixels.chunks_exact(stride).enumerate() {
        for (column, pixel) in bytes.chunks_exact(4).enumerate() {
            let expected = if (row, column) == (13, 13) {
                [255, 255, 255, 0]
            } else {
                [36, 29, 20, 0]
            };
            assert_eq!(pixel, expected);
        }
    }
}

fn recognize_pass(
    bitmap: &Bitmap,
    prefer_chinese: bool,
    double_scale: bool,
) -> Result<String, String> {
    objc::rc::autoreleasepool(|| unsafe {
        // The image and handler drop before the borrowed byte buffer.
        let provider = CGDataProvider::from_slice(&bitmap.pixels);
        let image = CGImage::new(
            bitmap.width as usize,
            bitmap.height as usize,
            8,
            32,
            bitmap.width as usize * 4,
            &CGColorSpace::create_device_rgb(),
            BGRA,
            &provider,
            false,
            0,
        );
        let image = if double_scale {
            let width = 2 * image.width();
            let height = 2 * image.height();
            let scaled = CGContext::create_bitmap_context(
                None,
                width,
                height,
                8,
                width * 4,
                &CGColorSpace::create_device_rgb(),
                BGRA,
            );
            scaled.draw_image(
                CGRect::new(
                    &CGPoint::new(0., 0.),
                    &CGSize::new(width as f64, height as f64),
                ),
                &image,
            );
            scaled.create_image().ok_or("无法放大截图以识别小字")?
        } else {
            image
        };
        let request: *mut Object = msg_send![class!(VNRecognizeTextRequest), new];
        let request = StrongPtr::new(request);
        let revisions: *mut Object = msg_send![class!(VNRecognizeTextRequest), supportedRevisions];
        let has_revision_two: objc::runtime::BOOL = msg_send![revisions,containsIndex:2usize];
        if prefer_chinese && has_revision_two != objc::runtime::NO {
            // Revision 2 is the first model with Chinese support. The newer
            // model stalls during command-line worker cold start on macOS 27.
            let _: () = msg_send![*request,setRevision:2usize];
            let _: () = msg_send![*request,setRecognitionLevel:0isize];
            let _: () = msg_send![*request,setUsesLanguageCorrection:objc::runtime::NO];
            let names = [c"zh-Hans", c"zh-Hant", c"en-US"].map(|name| {
                let name: *mut Object =
                    msg_send![class!(NSString),stringWithUTF8String:name.as_ptr()];
                name
            });
            let names: *mut Object =
                msg_send![class!(NSArray),arrayWithObjects:names.as_ptr() count:names.len()];
            let _: () = msg_send![*request,setRecognitionLanguages:names];
        } else {
            let _: () = msg_send![*request, setRecognitionLevel:1isize];
        }
        let handler: *mut Object = msg_send![class!(VNImageRequestHandler), alloc];
        let options: *mut Object = msg_send![class!(NSDictionary), dictionary];
        let handler: *mut Object =
            msg_send![handler, initWithCGImage:image.as_ptr() options:options];
        let handler = StrongPtr::new(handler);
        let requests: *mut Object = msg_send![class!(NSArray), arrayWithObject:*request];
        let mut error: *mut Object = ptr::null_mut();
        let ok: objc::runtime::BOOL =
            msg_send![*handler, performRequests:requests error:&mut error];
        if ok == objc::runtime::NO {
            return Err("本机文字识别失败，请重试".into());
        }
        let results: *mut Object = msg_send![*request, results];
        let count: usize = msg_send![results, count];
        let mut text = String::new();
        for i in 0..count {
            let observation: *mut Object = msg_send![results, objectAtIndex:i];
            let candidates: *mut Object = msg_send![observation, topCandidates:1usize];
            let first: *mut Object = msg_send![candidates, firstObject];
            let line: CFStringRef = msg_send![first, string];
            if !line.is_null() {
                use core_foundation::{base::TCFType, string::CFString};
                let line = CFString::wrap_under_get_rule(line).to_string();
                if text.len() + line.len() + 1 > super::MAX_TEXT {
                    return Err("识别文字过多，请缩小选区".into());
                }
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&line);
            }
        }
        Ok(text)
    })
}
