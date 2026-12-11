// Native GPUI popup with public fixture text. Dispatch events to this window only.
use super::*;

// Queue AppKit events on this fixture's window, without moving the global pointer.
fn post_event(w: &Window, kind: usize, position: Point<Pixels>) {
    use cocoa::base::{id, nil, NO};
    use cocoa::foundation::{NSPoint, NSRect, NSString};
    use objc::{class, msg_send, sel, sel_impl};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let RawWindowHandle::AppKit(handle) = HasWindowHandle::window_handle(w).unwrap().as_raw()
    else {
        unreachable!()
    };
    unsafe {
        let view = handle.ns_view.as_ptr() as id;
        let native: id = msg_send![view, window];
        let frame: NSRect = msg_send![view, bounds];
        let location = NSPoint::new(
            f32::from(position.x) as f64,
            frame.size.height - f32::from(position.y) as f64,
        );
        let number: isize = msg_send![native, windowNumber];
        let event: id = if kind == 10 || kind == 11 {
            let key: cocoa::base::BOOL = msg_send![native, isKeyWindow];
            assert!(
                key != NO,
                "keyboard verification requires an unlocked desktop with the fixture panel active"
            );
            let c: id = msg_send![NSString::alloc(nil).init_str("c"), autorelease];
            msg_send![class!(NSEvent), keyEventWithType:kind location:location modifierFlags:(1usize << 20)
                timestamp:0.0f64 windowNumber:number context:nil characters:c charactersIgnoringModifiers:c
                isARepeat:NO keyCode:8u16]
        } else {
            msg_send![class!(NSEvent), mouseEventWithType:kind location:location
            modifierFlags:0usize timestamp:0.0f64 windowNumber:number context:nil
            eventNumber:1isize clickCount:1isize pressure:1.0f32]
        };
        let app: id = msg_send![class!(NSApplication), sharedApplication];
        let _: () = msg_send![app, postEvent:event atStart:NO];
    }
}

pub(super) fn run() {
    Application::new().run(|app| {
        setup_app_menus(app, mpsc::channel().0, None);
        menubar::install_edit_menu();
        app.spawn(async move |cx| {
            let screen = macos_display::screens()[0].bounds;
            let anchor = SelBounds {
                x: screen.x + 100.,
                y: screen.y + 100.,
                w: 30.,
                h: 16.,
            };
            let body = "选择两字，再复制余下的译文。";
            let (popup, geom) =
                open_popup_window(cx, PopupContent::Result(body.into()), anchor, None).unwrap();
            let geom = sync_popup_geometry(cx, &popup, geom);
            let handle = AnyWindowHandle::from(popup);
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;

            let send = |cx: &mut AsyncApp, pos: Point<Pixels>, kind| {
                handle
                    .update(cx, |_, w, _| post_event(w, kind, pos))
                    .unwrap();
            };
            let start = point(px(POPUP_PAD + 1.), px(POPUP_PAD + POPUP_DRAG_H + 12.));
            let end = start + point(px(2. * POPUP_FONT_PT), px(0.));
            send(cx, start, 1); // left mouse down
            send(cx, end, 6); // left mouse dragged
            send(cx, end, 2); // left mouse up
            cx.background_executor()
                .timer(Duration::from_millis(150))
                .await;
            assert_eq!(
                popup
                    .update(cx, |v, _, _| v.copy_text())
                    .unwrap()
                    .as_deref(),
                Some("选择")
            );

            let previous = clipboard::snapshot();
            send(cx, end, 10);
            send(cx, end, 11);
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;
            let count = clipboard::change_count();
            let copied = clipboard::is_self_inflicted(count)
                && clipboard::read_string().as_deref() == Some("选择");
            if copied && clipboard::change_count() == count {
                if let Some(previous) = previous {
                    clipboard::restore(&previous);
                } else {
                    clipboard::clear();
                }
                clipboard::note_own_write();
            }
            assert!(copied, "Cmd+C did not copy the selected body text");
            let pin = point(
                px(POPUP_W - POPUP_PAD - 11.),
                px(geom.card_h - POPUP_PAD - 13.),
            );
            for expected in [true, false] {
                send(cx, pin, 1);
                send(cx, pin, 2);
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                assert_eq!(
                    popup.update(cx, |v, _, _| v.pin.is_pinned()).unwrap(),
                    expected
                );
            }
            eprintln!("[beek-card-test] PASS partial_selection=true cmd_c=true pin_toggle=true");
            cx.update(|app| app.quit()).unwrap();
        })
        .detach();
    });
}
