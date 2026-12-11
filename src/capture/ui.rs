//! GPUI capture overlay and an isolated translation-card presentation.
use super::{native, Bitmap, Input, Job, Region, MAX_TEXT};
use crate::core::{
    appearance::{POPUP_DRAG_H, POPUP_PAD, POPUP_W},
    display_geometry::Rect,
    stream::{Mailbox, Pool, Progress, Request},
};
#[cfg(target_os = "macos")]
use crate::platform::capture_input::{self as input, TextInput};
#[cfg(windows)]
use crate::platform::windows::{
    input::{ClipboardIntent, TextInput},
    native::hwnd,
};
use gpui::{prelude::*, *};
use std::{
    sync::{mpsc, Arc},
    thread,
    time::{Duration, Instant},
};

const INITIAL_CARD_HEIGHT: f32 = 144.;
const SOURCE_LIMIT: f32 = 144.;
const TRANSLATION_LIMIT: f32 = 176.;
const OVERLAY_LIMIT: Duration = Duration::from_secs(60);
const CARD_MARGIN: f64 = 8.;

fn fit_card(mut frame: Rect, work: Rect, scale: f64) -> Rect {
    let margin = CARD_MARGIN * scale;
    frame.w = frame.w.min((work.w - 2. * margin).max(1.));
    frame.h = frame.h.min((work.h - 2. * margin).max(1.));
    frame.x = frame.x.clamp(
        work.x + margin,
        (work.x + work.w - margin - frame.w).max(work.x + margin),
    );
    frame.y = frame.y.clamp(
        work.y + margin,
        (work.y + work.h - margin - frame.h).max(work.y + margin),
    );
    frame
}

fn card_scale(_window: &Window) -> f64 {
    #[cfg(windows)]
    return f64::from(_window.scale_factor());
    #[cfg(target_os = "macos")]
    return 1.;
}

#[derive(Clone, Copy)]
pub struct Screen {
    pub rect: Rect,
    pub id: u32,
    pub scale: f64,
    pub pixels_per_unit: [f64; 2],
}

impl Screen {
    fn selection(self, a: Point<Pixels>, b: Point<Pixels>) -> Option<Region> {
        let snap = |p: Pixels, limit: f64, density: f64| {
            let coordinate = f64::from(f32::from(p)) * self.scale;
            ((coordinate * density).round() / density).clamp(0., limit)
        };
        let to_screen = |p: Point<Pixels>| {
            [
                snap(p.x, self.rect.w, self.pixels_per_unit[0]),
                snap(p.y, self.rect.h, self.pixels_per_unit[1]),
            ]
        };
        let [ax, ay] = to_screen(a);
        let [bx, by] = to_screen(b);
        let (width, height) = ((ax - bx).abs(), (ay - by).abs());
        if width < 8. || height < 8. {
            return None;
        }
        Some(Region {
            x: self.rect.x + ax.min(bx),
            y: self.rect.y + ay.min(by),
            width,
            height,
            display: self.id,
        })
    }
}

enum Event {
    Selected(Region),
    Reframe,
    Retry,
    Close,
    Permission,
    Translate(String),
    Copy(String),
    #[cfg(windows)]
    Edit(Entity<TextInput>, ClipboardIntent),
    Drag([f64; 2], [f64; 2]),
}
type Tx = mpsc::SyncSender<Event>;

struct Overlay {
    screen: Screen,
    focus: FocusHandle,
    start: Option<Point<Pixels>>,
    end: Point<Pixels>,
    tx: Tx,
}

impl Overlay {
    fn scale(&self, _window: &Window) -> f64 {
        #[cfg(windows)]
        return f64::from(_window.scale_factor());
        #[cfg(target_os = "macos")]
        return self.screen.scale;
    }

    fn finish_selection(&mut self, end: Point<Pixels>, scale: f64) {
        let Some(start) = self.start.take() else {
            return;
        };
        let mut screen = self.screen;
        screen.scale = scale;
        if let Some(region) = screen.selection(start, end) {
            #[cfg(target_os = "macos")]
            if super::trace_geometry() {
                eprintln!("[beek-capture-trace] start={start:?} drawn_end={:?} released_end={end:?} cursor={:?} region=({}, {}, {}x{}) display={:?}",
                    self.end, native::cursor(), region.x, region.y, region.width, region.height, screen.rect);
            }
            let _ = self.tx.try_send(Event::Selected(region));
        }
    }
}

impl Render for Overlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let scrim = |x: Pixels, y: Pixels, w: Pixels, h: Pixels| {
            div()
                .absolute()
                .left(x)
                .top(y)
                .w(w.max(px(0.)))
                .h(h.max(px(0.)))
                .bg(rgba(0x171e25a0))
        };
        let screen = Screen {
            scale: self.scale(window),
            ..self.screen
        };
        let selection = self
            .start
            .and_then(|start| screen.selection(start, self.end));
        let background = if let Some(region) = selection {
            let logical = |coordinate: f64| px((coordinate / screen.scale) as f32);
            let l = logical(region.x - screen.rect.x);
            let r = l + logical(region.width);
            let t = logical(region.y - screen.rect.y);
            let b = t + logical(region.height);
            div()
                .child(scrim(px(0.), px(0.), viewport.width, t))
                .child(scrim(px(0.), b, viewport.width, viewport.height - b))
                .child(scrim(px(0.), t, l, b - t))
                .child(scrim(r, t, viewport.width - r, b - t))
                .child(
                    div()
                        .absolute()
                        .left(l)
                        .top(t)
                        .w(r - l)
                        .h(b - t)
                        .border_1()
                        .border_color(rgb(0xffd566)),
                )
        } else {
            scrim(px(0.), px(0.), viewport.width, viewport.height)
        };
        div()
            .id("beek-screen-capture")
            .relative()
            .size_full()
            .track_focus(&self.focus)
            .cursor(CursorStyle::Crosshair)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, _| {
                if e.keystroke.key == "escape" {
                    let _ = this.tx.try_send(Event::Close);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, _| {
                    let _ = this.tx.try_send(Event::Close);
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, _, cx| {
                    this.start = Some(e.position);
                    this.end = e.position;
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if this.start.is_some() && event.dragging() {
                    this.end = event.position;
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, window, cx| {
                    this.finish_selection(event.position, this.scale(window));
                    cx.notify();
                }),
            )
            .child(background)
            .when(self.start.is_none(), |node| {
                node.child(
                    div()
                        .absolute()
                        .bottom(px(26.))
                        .w_full()
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .px_3()
                                .py_2()
                                .rounded_md()
                                .bg(rgb(0x222827))
                                .text_color(white())
                                .text_sm()
                                .child(crate::core::localization::tr(
                                    "拖动框选文字 · 松手即翻译 · Esc 取消",
                                )),
                        ),
                )
            })
    }
}

struct Card {
    focus: FocusHandle,
    tx: Tx,
    source: String,
    translation: String,
    message: String,
    retry_ocr: bool,
    retry_translation: bool,
    permission: bool,
    source_scroll: ScrollHandle,
    translation_scroll: ScrollHandle,
    fields: Vec<Entity<TextInput>>,
    editor_subscriptions: Vec<Subscription>,
}

impl Card {
    fn new(cx: &mut Context<Self>, tx: Tx) -> Self {
        Self {
            focus: cx.focus_handle(),
            tx,
            source: String::new(),
            translation: String::new(),
            message: String::new(),
            retry_ocr: false,
            retry_translation: false,
            permission: false,
            source_scroll: ScrollHandle::new(),
            translation_scroll: ScrollHandle::new(),
            fields: Vec::new(),
            editor_subscriptions: Vec::new(),
        }
    }

    fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.source.lines().count() > 96 {
            self.message = "原文行数过多，请缩小选区后再修改".into();
            cx.notify();
            return;
        }
        self.fields = self
            .source
            .split('\n')
            .map(|line| {
                cx.new(|cx| {
                    let mut field = TextInput::new(cx, "");
                    field.set_compact(true, cx);
                    field.set_value(line, cx);
                    field
                })
            })
            .collect();
        self.editor_subscriptions = self
            .fields
            .iter()
            .map(|field| cx.observe(field, |_, _, cx| cx.notify()))
            .collect();
        self.source_scroll.set_offset(Point::default());
        #[cfg(windows)]
        self.editor_subscriptions
            .extend(self.fields.iter().map(|field| {
                cx.subscribe(field, |this, field, event: &ClipboardIntent, _| {
                    let _ = this.tx.try_send(Event::Edit(field, event.clone()));
                })
            }));
        native::focus_editor(window);
        if let Some(first) = self.fields.first() {
            first.read(cx).focus(window);
        }
        cx.notify();
    }
    fn finish_edit(&mut self) {
        self.fields.clear();
        self.editor_subscriptions.clear();
        self.source_scroll.set_offset(Point::default());
    }

    fn button(
        id: &'static str,
        label: &'static str,
        accent: bool,
        listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .cursor_pointer()
            .text_xs()
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(rgb(if accent { 0xe4c778 } else { 0xe7e9e4 }))
            .bg(rgb(if accent { 0xffedb5 } else { 0xf4f5f1 }))
            .hover(|s| s.bg(rgb(0xf3e1aa)))
            .child(crate::core::localization::tr(label))
            .on_click(listener)
    }
}

impl Render for Card {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let edit = !self.fields.is_empty();
        let field_value = edit.then(|| {
            self.fields
                .iter()
                .map(|e| e.read(cx).value())
                .collect::<Vec<_>>()
                .join("\n")
        });
        let valid = field_value.as_ref().is_some_and(|text| {
            !text.trim().is_empty() && text.len() <= MAX_TEXT && text.trim() != self.source.trim()
        });
        let bar = div()
            .id("beek-capture-drag")
            .w_full()
            .h(px(POPUP_DRAG_H))
            .mb(px(6.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .cursor(CursorStyle::ClosedHand)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, _| {
                    if let Some(origin) = native::card_position(window) {
                        let _ = this.tx.try_send(Event::Drag(native::cursor(), origin));
                    }
                }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .w(px(if cfg!(windows) { 22. } else { 16. }))
                            .h(px(2.))
                            .rounded(px(1.))
                            .bg(rgb(0xd0d0d0)),
                    )
                    .when(cfg!(windows), |s| {
                        s.child(div().w(px(22.)).h(px(2.)).rounded(px(1.)).bg(rgb(0xd0d0d0)))
                    }),
            );
        let heading = div()
            .flex()
            .justify_between()
            .items_center()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(crate::core::localization::tr("截图翻译")),
            )
            .child(
                div()
                    .id("capture-close")
                    .px_2()
                    .cursor_pointer()
                    .text_color(rgb(0x737872))
                    .child("×")
                    .on_click(cx.listener(|this, _, _, _| {
                        let _ = this.tx.try_send(Event::Close);
                    })),
            );
        let original = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_xs()
                    .text_color(rgb(0x5b6259))
                    .child(crate::core::localization::tr("原文"))
                    .when(!edit, |node| {
                        node.child(
                            div()
                                .id("capture-edit")
                                .px_1()
                                .cursor_pointer()
                                .child("✎")
                                .hover(|s| s.bg(rgb(0xeeeeee)))
                                .on_click(cx.listener(|this, _, w, cx| this.edit(w, cx))),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .id("capture-source-area")
                    .max_h(px(SOURCE_LIMIT))
                    .overflow_y_scroll()
                    .track_scroll(&self.source_scroll)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_shrink_0()
                            .when(edit, |node| node.children(self.fields.iter().cloned()))
                            .when(!edit, |node| {
                                node.text_sm()
                                    .whitespace_normal()
                                    .text_color(rgb(0x4d544b))
                                    .child(self.source.clone())
                            }),
                    ),
            );
        let target = div()
            .flex()
            .flex_col()
            .bg(rgb(0xf2f5ec))
            .rounded_md()
            .p_2()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(0x5b6259))
                    .child(crate::core::localization::tr("译文")),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .id("capture-target-area")
                    .max_h(px(TRANSLATION_LIMIT))
                    .overflow_y_scroll()
                    .track_scroll(&self.translation_scroll)
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_sm()
                            .whitespace_normal()
                            .child(self.translation.clone()),
                    ),
            );
        let footer = div()
            .flex()
            .pt_2()
            .border_t_1()
            .border_color(rgb(0xe6e8e2))
            .items_center()
            .justify_between()
            .gap_1()
            .child(crate::icons::footer_brand(cx, rgb(0x666c64)))
            .child(
                div()
                    .flex()
                    .gap_1()
                    .items_center()
                    .when(!edit && !self.translation.is_empty(), |node| {
                        node.child(
                            div()
                                .id("capture-copy")
                                .w(px(22.))
                                .h(px(22.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .rounded_md()
                                .hover(|s| s.bg(rgb(0xeeeeee)))
                                .child(crate::icons::copy_outline(false))
                                .on_click(cx.listener(|this, _, _, _| {
                                    let _ = this.tx.try_send(Event::Copy(this.translation.clone()));
                                })),
                        )
                    })
                    .when(self.permission, |node| {
                        node.child(Self::button(
                            "capture-permission",
                            "开启屏幕录制权限",
                            true,
                            cx.listener(|this, _, _, _| {
                                let _ = this.tx.try_send(Event::Permission);
                            }),
                        ))
                    })
                    .when(!edit && !self.permission, |node| {
                        node.child(Self::button(
                            "capture-reframe",
                            "重新框选",
                            false,
                            cx.listener(|this, _, _, _| {
                                let _ = this.tx.try_send(Event::Reframe);
                            }),
                        ))
                    })
                    .when(self.retry_ocr, |node| {
                        node.child(Self::button(
                            "capture-ocr-retry",
                            "重试",
                            true,
                            cx.listener(|this, _, _, _| {
                                let _ = this.tx.try_send(Event::Retry);
                            }),
                        ))
                    })
                    .when(self.retry_translation && !edit, |node| {
                        node.child(Self::button(
                            "capture-translation-retry",
                            "重试翻译",
                            true,
                            cx.listener(|this, _, _, _| {
                                let _ = this.tx.try_send(Event::Translate(this.source.clone()));
                            }),
                        ))
                    })
                    .when(edit, |node| {
                        node.child(Self::button(
                            "capture-edit-cancel",
                            "取消",
                            false,
                            cx.listener(|this, _, _, cx| {
                                this.finish_edit();
                                cx.notify();
                            }),
                        ))
                    })
                    .when(valid, |node| {
                        node.child(Self::button(
                            "capture-retranslate",
                            "重新翻译",
                            true,
                            cx.listener(move |this, _, _, cx| {
                                if let Some(value) = field_value.as_ref() {
                                    let _ =
                                        this.tx.try_send(Event::Translate(value.trim().to_owned()));
                                }
                                this.finish_edit();
                                cx.notify();
                            }),
                        ))
                    }),
            );
        let content = div()
            .flex()
            .flex_col()
            .id("beek-capture-result")
            .track_focus(&self.focus)
            .w_full()
            .flex_shrink_0()
            .overflow_hidden()
            .bg(white())
            .rounded(px(12.))
            .shadow_lg()
            .p(px(POPUP_PAD))
            .gap_2()
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape" {
                    if this.fields.is_empty() {
                        let _ = this.tx.try_send(Event::Close);
                    } else {
                        this.finish_edit();
                        cx.notify();
                    }
                }
            }))
            .child(bar)
            .child(heading)
            .when(!self.source.is_empty(), |node| {
                node.child(original).child(target)
            })
            .when(!self.message.is_empty(), |node| {
                node.child(
                    div()
                        .text_xs()
                        .text_color(rgb(0x5d6358))
                        .child(crate::core::localization::tr(&self.message).to_owned()),
                )
            })
            .child(footer);
        let scale = card_scale(window);
        let origin = native::card_position(window);
        let work = origin.and_then(native::work_area);
        div()
            .on_children_prepainted(move |children, window, cx| {
                let [x, y] = origin.unwrap_or_default();
                let requested = Rect {
                    x,
                    y,
                    w: f64::from(POPUP_W) * scale,
                    h: f64::from(f32::from(children[0].size.height.ceil())) * scale,
                };
                let fit = work.map_or(requested, |work| fit_card(requested, work, scale));
                let size = size(
                    px((fit.w / scale).floor() as f32),
                    px((fit.h / scale).floor() as f32),
                );
                let current = window.viewport_size();
                if (current.width - size.width).abs() > px(0.5)
                    || (current.height - size.height).abs() > px(0.5)
                {
                    // GPUI applies the resize asynchronously, so its native
                    // callback can update the drawable and viewport together.
                    window.defer(cx, move |window, _| window.resize(size));
                } else if origin.is_some() && ((fit.x - x).abs() > 0.5 || (fit.y - y).abs() > 0.5) {
                    window.defer(cx, move |window, _| native::move_card(window, fit.x, fit.y));
                }
            })
            .id("capture-card-viewport")
            .w_full()
            .when_some(work, |node, work| {
                let available_height = (work.h / scale - 2. * CARD_MARGIN).floor().max(1.);
                node.max_h(px(available_height as f32)).overflow_y_scroll()
            })
            .child(content)
    }
}

pub struct Session {
    tx: Tx,
    rx: mpsc::Receiver<Event>,
    overlay: Option<(WindowHandle<Overlay>, Instant)>,
    card: Option<WindowHandle<Card>>,
    screen: Option<Screen>,
    region: Option<Region>,
    pending: Option<(Input, Instant)>,
    job: Option<(u64, Job)>,
    image: Option<Arc<Bitmap>>,
    prepare: Option<mpsc::Receiver<(u64, Result<Request, String>)>>,
    pool: Option<Arc<Pool>>,
    mailbox: Option<Mailbox>,
    generation: u64,
    drag: Option<([f64; 2], [f64; 2])>,
    mouse_was_pressed: bool,
    #[cfg(windows)]
    clipboard_edit: Option<(Entity<TextInput>, ClipboardIntent)>,
}

impl Session {
    pub fn new(cx: &mut App, pool: Option<Arc<Pool>>) -> Self {
        #[cfg(target_os = "macos")]
        input::bind(cx);
        #[cfg(windows)]
        let _ = cx;
        let (tx, rx) = mpsc::sync_channel(8);
        Self {
            tx,
            rx,
            overlay: None,
            card: None,
            screen: None,
            region: None,
            pending: None,
            job: None,
            image: None,
            prepare: None,
            pool,
            mailbox: None,
            generation: 0,
            drag: None,
            mouse_was_pressed: false,
            #[cfg(windows)]
            clipboard_edit: None,
        }
    }

    pub fn framing(&self) -> bool {
        self.overlay.is_some()
            || self.pending.is_some()
            || (self.card.is_none()
                && self
                    .job
                    .as_ref()
                    .is_some_and(|(g, _)| *g == self.generation))
    }

    pub fn cancel(&mut self, cx: &mut AsyncApp) {
        self.generation = self.generation.wrapping_add(1);
        self.close_overlay(cx);
        if let Some(window) = self.card.take() {
            let _ = window.update(cx, |_, w, _| w.remove_window());
        }
        if let Some((_, job)) = &self.job {
            job.cancel();
        }
        self.pending = None;
        if let Some(pool) = &self.pool {
            pool.cancel_pending();
        }
        self.mailbox = None;
        self.image = None;
        self.region = None;
        self.drag = None;
        #[cfg(windows)]
        {
            self.clipboard_edit = None;
        }
    }

    #[cfg(windows)]
    pub fn clipboard_edit(&mut self) -> Option<(Entity<TextInput>, ClipboardIntent)> {
        self.clipboard_edit.take()
    }
    #[cfg(windows)]
    pub fn editor_hwnd(
        &self,
        field: &Entity<TextInput>,
        cx: &mut AsyncApp,
    ) -> Option<windows::Win32::Foundation::HWND> {
        self.card?
            .update(cx, |card, w, _| {
                card.fields.contains(field).then(|| hwnd(w).ok()).flatten()
            })
            .ok()
            .flatten()
    }
    fn close_overlay(&mut self, cx: &mut AsyncApp) {
        if let Some((window, _)) = self.overlay.take() {
            let _ = window.update(cx, |_, w, _| w.remove_window());
        }
    }

    pub fn begin(&mut self, cx: &mut AsyncApp) {
        self.cancel(cx);
        self.screen = native::screen();
        let Some(screen) = self.screen else {
            return;
        };
        if !native::permission() {
            self.ensure_card(cx);
            self.update_card(cx, |card| {
                #[cfg(target_os = "macos")]
                {
                    card.permission = true;
                    card.message =
                        "开启权限后，请再次唤起截图翻译。截图在本机识别，文字交给当前翻译服务。"
                            .into();
                }
                #[cfg(windows)]
                {
                    card.message = "当前桌面不可截图，请解锁后重试".into();
                }
            });
            return;
        }
        let tx = self.tx.clone();
        let bounds = screen.rect;
        let open = cx
            .update(|app| {
                #[cfg(target_os = "macos")]
                let display_id = app
                    .displays()
                    .iter()
                    .find(|d| u32::from(d.id()) == screen.id)
                    .map(|d| d.id());
                #[cfg(windows)]
                let display_id = None;
                app.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.), px(0.)),
                            size(
                                px((bounds.w / screen.scale) as f32),
                                px((bounds.h / screen.scale) as f32),
                            ),
                        ))),
                        display_id,
                        titlebar: None,
                        focus: true,
                        show: false,
                        kind: if cfg!(target_os = "macos") {
                            WindowKind::PopUp
                        } else {
                            WindowKind::Normal
                        },
                        is_movable: false,
                        is_resizable: false,
                        is_minimizable: false,
                        window_background: WindowBackgroundAppearance::Transparent,
                        ..Default::default()
                    },
                    |window, cx| {
                        cx.new(|cx| {
                            let focus = cx.focus_handle();
                            window.focus(&focus);
                            Overlay {
                                screen,
                                focus,
                                start: None,
                                end: point(px(0.), px(0.)),
                                tx,
                            }
                        })
                    },
                )
            })
            .ok()
            .and_then(Result::ok);
        if let Some(window) = open {
            if window
                .update(cx, |_, w, _| native::place(w, bounds, true))
                .is_ok_and(|r| r.is_ok())
            {
                self.overlay = Some((window, Instant::now()));
            } else {
                let _ = window.update(cx, |_, w, _| w.remove_window());
            }
        }
    }

    fn ensure_card(&mut self, cx: &mut AsyncApp) {
        if self.card.is_some() {
            return;
        }
        let Some(screen) = self.screen else {
            return;
        };
        let at = self
            .region
            .map(|r| [r.x + r.width, r.y + r.height])
            .unwrap_or_else(native::cursor);
        let center = [
            screen.rect.x + screen.rect.w / 2.,
            screen.rect.y + screen.rect.h / 2.,
        ];
        let work = native::work_area(center).unwrap_or(screen.rect);
        let initial = fit_card(
            Rect {
                x: at[0] + CARD_MARGIN * screen.scale,
                y: at[1] + CARD_MARGIN * screen.scale,
                w: f64::from(POPUP_W) * screen.scale,
                h: f64::from(INITIAL_CARD_HEIGHT) * screen.scale,
            },
            work,
            screen.scale,
        );
        let bounds = Rect {
            w: initial.w / screen.scale,
            h: initial.h / screen.scale,
            ..initial
        };
        let tx = self.tx.clone();
        let open = cx
            .update(|app| {
                app.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.), px(0.)),
                            size(px(bounds.w as f32), px(bounds.h as f32)),
                        ))),
                        focus: false,
                        show: false,
                        is_movable: false,
                        is_resizable: false,
                        kind: WindowKind::PopUp,
                        titlebar: None,
                        window_background: WindowBackgroundAppearance::Transparent,
                        ..Default::default()
                    },
                    |_, cx| cx.new(|cx| Card::new(cx, tx)),
                )
            })
            .ok()
            .and_then(Result::ok);
        if let Some(window) = open {
            if window
                .update(cx, |_, w, _| native::place(w, bounds, false))
                .is_ok_and(|r| r.is_ok())
            {
                self.card = Some(window);
                self.mouse_was_pressed = native::mouse_pressed();
            } else {
                let _ = window.update(cx, |_, w, _| w.remove_window());
            }
        }
    }
    fn update_card(&self, cx: &mut AsyncApp, f: impl FnOnce(&mut Card)) {
        if let Some(card) = self.card {
            let _ = card.update(cx, |card, _, cx| {
                f(card);
                cx.notify();
            });
        }
    }
    fn load_image(&mut self, cx: &mut AsyncApp, input: Input) {
        if self.job.is_some() {
            self.ensure_card(cx);
            self.update_card(cx, |c| c.message = "上一次识别正在退出，请重试".into());
            self.pending = None;
            return;
        }
        match Job::start(input) {
            Ok(job) => {
                self.job = Some((self.generation, job));
                self.update_card(cx, |c| {
                    c.message = "正在识别…".into();
                    c.retry_ocr = false;
                });
            }
            Err(error) => {
                self.ensure_card(cx);
                self.update_card(cx, |c| c.message = error);
            }
        }
    }

    pub fn tick<P: FnOnce() -> Result<Request, String> + Send + 'static>(
        &mut self,
        cx: &mut AsyncApp,
        prepare: impl FnOnce(String) -> P,
        mut copy: impl FnMut(String),
    ) {
        if self
            .overlay
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() > OVERLAY_LIMIT)
        {
            self.cancel(cx);
        }
        let mut translate = None;
        while let Ok(event) = self.rx.try_recv() {
            match event {
                Event::Selected(region) if self.overlay.is_some() => {
                    self.close_overlay(cx);
                    self.region = Some(region);
                    // Let the native compositor remove the selection border before reading pixels.
                    self.pending = Some((
                        Input::Region(region),
                        Instant::now() + Duration::from_millis(65),
                    ));
                }
                Event::Reframe => self.begin(cx),
                Event::Retry => {
                    if let Some(image) = self.image.clone() {
                        self.load_image(cx, Input::Retry(image));
                    }
                }
                Event::Close => {
                    self.cancel(cx);
                    translate = None;
                }
                Event::Permission => {
                    self.cancel(cx);
                    native::request_permission();
                }
                Event::Translate(text) => translate = Some(text),
                Event::Copy(text) => {
                    if !text.trim().is_empty() {
                        copy(text);
                    }
                }
                #[cfg(windows)]
                Event::Edit(field, intent) => self.clipboard_edit = Some((field, intent)),
                Event::Drag(start, origin) => self.drag = Some((start, origin)),
                _ => {}
            }
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|(_, at)| Instant::now() >= *at)
        {
            if let Some((input, _)) = self.pending.take() {
                self.load_image(cx, input);
            }
        }
        if self.card.is_none()
            && self.job.as_ref().is_some_and(|(g, job)| {
                *g == self.generation && job.captured.load(std::sync::atomic::Ordering::Acquire)
            })
        {
            self.ensure_card(cx);
            self.update_card(cx, |card| card.message = "正在识别…".into());
        }
        if let Some((generation, result)) =
            self.job
                .as_ref()
                .and_then(|(g, job)| match job.result.try_recv() {
                    Ok(result) => Some((*g, result)),
                    Err(mpsc::TryRecvError::Disconnected) => Some((
                        *g,
                        super::Outcome {
                            image: None,
                            text: Err("本机识别助手已退出".into()),
                        },
                    )),
                    Err(mpsc::TryRecvError::Empty) => None,
                })
        {
            self.job = None;
            if generation == self.generation {
                self.ensure_card(cx);
                match result.text {
                    Ok(text) => {
                        self.image = None;
                        translate = Some(text);
                    }
                    Err(error) => {
                        self.image = result.image;
                        self.update_card(cx, |card| {
                            card.message = error;
                            card.retry_ocr = self.image.is_some();
                        });
                    }
                }
            }
        }
        if let Some(result) = self.prepare.as_ref().and_then(|rx| match rx.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Disconnected) => {
                Some((self.generation, Err("翻译设置暂不可用".into())))
            }
            Err(mpsc::TryRecvError::Empty) => None,
        }) {
            self.prepare = None;
            if result.0 == self.generation {
                match result.1 {
                    Ok(request) => {
                        self.mailbox = Some(
                            self.pool
                                .get_or_insert_with(|| Arc::new(Pool::new()))
                                .submit_translation(request),
                        );
                    }
                    Err(error) => self.update_card(cx, |card| {
                        card.message = error;
                        card.retry_translation = true;
                    }),
                }
            }
        }
        if let Some(text) =
            translate.filter(|text| !text.trim().is_empty() && text.len() <= MAX_TEXT)
        {
            let request = prepare(text.clone());
            self.start_translation(cx, text, request);
        }
        if let Some(progress) = self
            .mailbox
            .as_ref()
            .map(|m| std::mem::replace(&mut *m.lock().unwrap(), Progress::Idle))
        {
            let complete = matches!(progress, Progress::Done(_));
            if !matches!(progress, Progress::Idle) {
                self.update_card(cx, |card| match progress {
                    Progress::Idle => {}
                    Progress::Queued | Progress::Loading => card.message = "正在翻译…".into(),
                    Progress::Text(text) => {
                        card.translation = text;
                        card.message.clear();
                    }
                    Progress::Done(Ok(text)) => {
                        card.translation = text;
                        card.message.clear();
                    }
                    Progress::Done(Err(error)) => {
                        card.message = error;
                        card.retry_translation = true;
                    }
                });
            }
            if complete {
                self.mailbox = None;
            }
        }
        self.pointer(cx);
    }

    fn start_translation(
        &mut self,
        cx: &mut AsyncApp,
        text: String,
        prepare: impl FnOnce() -> Result<Request, String> + Send + 'static,
    ) {
        if self.card.is_none() {
            return;
        }
        self.generation = self.generation.wrapping_add(1);
        if let Some(pool) = &self.pool {
            pool.cancel_pending();
        }
        self.mailbox = None;
        self.update_card(cx, |card| {
            card.source = text.clone();
            card.translation.clear();
            card.source_scroll.set_offset(Point::default());
            card.translation_scroll.set_offset(Point::default());
            card.message = "正在翻译…".into();
            card.retry_translation = false;
            card.retry_ocr = false;
        });
        if self.prepare.is_some() {
            self.update_card(cx, |card| {
                card.message = "翻译设置繁忙，请重试".into();
                card.retry_translation = true;
            });
            return;
        }
        let (tx, rx) = mpsc::sync_channel(1);
        let generation = self.generation;
        if thread::Builder::new()
            .name("beek-capture-translation".into())
            .spawn(move || {
                let _ = tx.send((generation, prepare()));
            })
            .is_ok()
        {
            self.prepare = Some(rx);
        } else {
            self.update_card(cx, |card| {
                card.message = "无法启动翻译，请重试".into();
                card.retry_translation = true;
            });
        }
    }

    fn pointer(&mut self, cx: &mut AsyncApp) {
        let Some(card) = self.card else {
            return;
        };
        let pressed = native::mouse_pressed();
        let was_pressed = std::mem::replace(&mut self.mouse_was_pressed, pressed);
        if let Some((start, origin)) = self.drag {
            if pressed {
                let p = native::cursor();
                let _ = card.update(cx, |_, w, _| {
                    let scale = card_scale(w);
                    let size = w.viewport_size();
                    let requested = Rect {
                        x: origin[0] + p[0] - start[0],
                        y: origin[1] + p[1] - start[1],
                        w: f64::from(f32::from(size.width)) * scale,
                        h: f64::from(f32::from(size.height)) * scale,
                    };
                    let frame = native::work_area(p)
                        .map_or(requested, |work| fit_card(requested, work, scale));
                    native::move_card(w, frame.x, frame.y);
                });
            } else {
                self.drag = None;
            }
            return;
        }
        if pressed && !was_pressed {
            let [x, y] = native::cursor();
            let outside = card
                .update(cx, |_, w, _| {
                    let Some([left, top]) = native::card_position(w) else {
                        return false;
                    };
                    #[cfg(windows)]
                    let scale = f64::from(w.scale_factor());
                    #[cfg(target_os = "macos")]
                    let scale = 1.;
                    x < left
                        || y < top
                        || x > left + f64::from(f32::from(w.viewport_size().width)) * scale
                        || y > top + f64::from(f32::from(w.viewport_size().height)) * scale
                })
                .unwrap_or(true);
            if outside {
                self.cancel(cx);
            }
        }
    }
}

#[cfg(all(target_os = "macos", feature = "test-fixtures"))]
pub fn layout_selftest() {
    Application::new().run(|app| {
        app.spawn(async |cx| {
            let mut session = cx.update(|app| Session::new(app, None)).unwrap();
            session.screen = native::screen();
            let screen = session.screen.expect("no screen for capture placement test");
            let work = native::work_area([
                screen.rect.x + screen.rect.w / 2.,
                screen.rect.y + screen.rect.h / 2.,
            ]).unwrap();
            session.region = Some(Region {
                x: work.x + work.w - 100., y: work.y + work.h - 36.,
                width: 96., height: 32., display: screen.id,
            });
            session.ensure_card(cx);
            let card = session.card.expect("capture card did not open");
            let content = [
                ("Reading the first line".to_owned(), "读第一行".to_owned()),
                (
                    "First line of the selected text.\nSecond line with more detail.\nThird line of the selection.".repeat(8),
                    "第一行译文。\n带有详细内容的第二行。\n第三行译文。\n".repeat(10),
                ),
                ("A single line again".to_owned(), "恢复单行".to_owned()),
            ];
            let mut heights = Vec::new();
            for (index, (source, translation)) in content.into_iter().enumerate() {
                session.update_card(cx, |card| {
                    card.source = source;
                    card.translation = translation;
                    card.source_scroll.set_offset(Point::default());
                    card.translation_scroll.set_offset(Point::default());
                });
                // Draw explicitly so the fixture works when the app is inactive.
                AnyWindowHandle::from(card)
                    .update(cx, |_, window, cx| window.draw(cx).clear())
                    .unwrap();
                cx.background_executor().timer(Duration::from_millis(120)).await;
                card.update(cx, |view, window, _| {
                    let original = &view.source_scroll;
                    let translated = &view.translation_scroll;
                    assert_eq!(original.offset().y, px(0.));
                    assert_eq!(translated.offset().y, px(0.));
                    for (name, handle) in [("source", original), ("translation", translated)] {
                        let first = handle.bounds_for_item(0).expect("missing text layout");
                        assert_eq!(first.top(), handle.bounds().top());
                        assert!(first.size.height > px(0.));
                        assert_eq!(handle.max_offset().height > px(0.), index == 1,
                            "case {index}, {name}: text {:?}, viewport {:?}, window {:?}",
                            first.size, handle.bounds().size, window.viewport_size());
                    }
                    let viewport = window.viewport_size().height;
                    assert_eq!(window.bounds().size.height, viewport, "window and drawable heights differ");
                    assert!(translated.bounds().bottom() < viewport, "translation is outside the drawable");
                    let [left, top] = native::card_position(window).unwrap();
                    let right = left + f64::from(f32::from(window.viewport_size().width));
                    let bottom = top + f64::from(f32::from(viewport));
                    assert!(left >= work.x && right <= work.x + work.w + 0.5);
                    assert!(top >= work.y && bottom <= work.y + work.h + 0.5,
                        "card escaped the visible work area in case {index}: top={top}, bottom={bottom}, work={work:?}");
                    heights.push(f32::from(viewport));
                }).unwrap();
            }
            assert!(heights[0] < 260., "short card had excess space: {heights:?}");
            assert!(heights[1] > heights[0] + 100., "long card did not grow: {heights:?}");
            assert_eq!(heights[0], heights[2], "card did not shrink: {heights:?}");
            session.cancel(cx);
            eprintln!("[beek-capture-layout] PASS heights={heights:?} dock_clear=true original_starts_at_first_line=true scroll_reaches_full_text=true");
            if native::permission() {
                capture_fixture(cx, &mut session).await;
            } else {
                eprintln!("[beek-capture-region] SKIP screen recording unavailable");
            }
            let _ = cx.update(|app| app.quit());
        }).detach();
    });
}

#[cfg(all(target_os = "macos", feature = "test-fixtures"))]
async fn capture_fixture(cx: &mut AsyncApp, session: &mut Session) {
    struct Fixture {
        image: Option<std::path::PathBuf>,
        selected_height: f32,
    }
    impl Render for Fixture {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let selected = div().w_full().h(px(self.selected_height));
            let selected = if let Some(image) = &self.image {
                selected.child(img(image.clone()).size_full())
            } else {
                selected
                    .p_2()
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .child("Native capture heading"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .child("The complete middle paragraph must be recognized."),
                    )
                    .child(
                        div()
                            .text_sm()
                            .child("The final sentence must also be included."),
                    )
            };
            div()
                .size_full()
                .bg(rgb(0x141d2e))
                .text_color(white())
                .child(selected)
                .child(div().child("Outside fixture sentinel"))
        }
    }
    let fixture_image =
        std::env::var_os("BEEK_CAPTURE_FIXTURE_IMAGE").map(std::path::PathBuf::from);
    let markers = if fixture_image.is_some() {
        ["main branch", "force pushing", "documentation"]
    } else {
        [
            "native capture heading",
            "complete middle paragraph",
            "final sentence",
        ]
    };
    let (width, height) = if fixture_image.is_some() {
        (533., 57.)
    } else {
        (540., 100.)
    };
    let screen = native::screen().unwrap();
    let window = cx
        .update(|app| {
            app.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Point::default(),
                        size(px(width), px(height + 32.)),
                    ))),
                    titlebar: None,
                    kind: WindowKind::PopUp,
                    focus: false,
                    show: false,
                    ..Default::default()
                },
                |_, cx| {
                    cx.new(|_| Fixture {
                        image: fixture_image,
                        selected_height: height,
                    })
                },
            )
        })
        .unwrap()
        .unwrap();
    let rect = Rect {
        x: screen.rect.x + 72.,
        y: screen.rect.y + 96.,
        w: f64::from(width),
        h: f64::from(height + 32.),
    };
    let position = window
        .update(cx, |_, window, _| {
            native::place(window, rect, false).unwrap();
            native::card_position(window).unwrap()
        })
        .unwrap();
    let [x, y] = [position[0] - screen.rect.x, position[1] - screen.rect.y]
        .map(|coordinate| px(coordinate as f32));
    let inset = 1. / screen.pixels_per_unit[0];
    let start = point(x + px(inset as f32), y);
    let end = point(x + px(width), y + px(height));
    session.begin(cx);
    let (overlay, _) = session.overlay.expect("selection overlay did not open");
    cx.background_executor()
        .timer(Duration::from_millis(450))
        .await;
    let drag = AnyWindowHandle::from(overlay)
        .update(cx, |_, window, cx| {
            window.draw(cx).clear();
            native::fixture_drag(window, start, end)
        })
        .unwrap();
    drag();
    let tick = |session: &mut Session, cx: &mut AsyncApp| {
        session.tick(
            cx,
            |_| || Err("fixture: no translation request".into()),
            |_| {},
        );
    };
    tick(session, cx);
    let selection = session.region.expect("drag did not select a region");
    assert!((selection.x - position[0] - inset).abs() < 0.01);
    assert!((selection.y - position[1]).abs() < 1.);
    assert_eq!(
        (selection.width, selection.height),
        (f64::from(width) - inset, f64::from(height))
    );
    let deadline = Instant::now() + Duration::from_secs(11);
    let text = loop {
        tick(session, cx);
        if let Some(card) = session.card {
            let text = card
                .update(cx, |view, _, _| view.source.to_lowercase())
                .unwrap();
            if !text.is_empty() {
                break text;
            }
        }
        assert!(Instant::now() < deadline, "drag-to-OCR timed out");
        cx.background_executor()
            .timer(Duration::from_millis(25))
            .await;
    };
    window
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    for expected in markers {
        assert!(text.contains(expected), "native capture missed {expected}");
    }
    assert!(
        !text.contains("sentinel"),
        "capture included the line below the selection"
    );
    session.mailbox = Some(Arc::new(std::sync::Mutex::new(Progress::Done(Ok(
        "可见的译文测试结果".into(),
    )))));
    tick(session, cx);
    cx.background_executor()
        .timer(Duration::from_millis(450))
        .await;
    let sample = session
        .card
        .unwrap()
        .update(cx, |view, window, _| {
            let [x, y] = native::card_position(window).unwrap();
            let target = view.translation_scroll.bounds();
            assert!(target.bottom() < window.viewport_size().height);
            assert!(target.bottom() > px(INITIAL_CARD_HEIGHT));
            Region {
                x: (x + f64::from(f32::from(target.right())) - 20.).round(),
                y: (y + f64::from(f32::from(target.center().y)) - 4.).round(),
                width: 8.,
                height: 8.,
                display: screen.id,
            }
        })
        .unwrap();
    let pixels = cx
        .background_executor()
        .spawn(async move { native::capture(sample) })
        .await
        .unwrap()
        .pixels;
    let green = pixels
        .chunks_exact(4)
        .filter(|pixel| {
            (i16::from(pixel[0]) - 236).abs() <= 5
                && (i16::from(pixel[1]) - 245).abs() <= 5
                && (i16::from(pixel[2]) - 242).abs() <= 5
        })
        .count();
    assert!(
        green > pixels.len() / 8,
        "the translated panel did not draw below the original viewport"
    );
    session.cancel(cx);
    eprintln!("[beek-capture-region] PASS appkit_drag=true heading=true body=true last_line=true outside_excluded=true translation_painted=true");
}

#[cfg(test)]
mod tests {
    use super::{fit_card, Screen};
    use crate::core::display_geometry::Rect;
    use gpui::{point, px};

    #[test]
    fn a_growing_card_stays_in_the_work_area() {
        let work = Rect {
            x: -1200.,
            y: -80.,
            w: 1150.,
            h: 680.,
        };
        let initial = Rect {
            x: -470.,
            y: 440.,
            w: 380.,
            h: 144.,
        };
        assert_eq!(fit_card(initial, work, 1.), initial);
        let grown = fit_card(Rect { h: 529., ..initial }, work, 1.);
        assert_eq!((grown.x, grown.y, grown.y + grown.h), (-470., 63., 592.));
        let tiny = Rect {
            w: 320.,
            h: 280.,
            ..work
        };
        let fitted = fit_card(grown, tiny, 1.);
        assert_eq!(
            (fitted.x, fitted.y, fitted.w, fitted.h),
            (-1192., -72., 304., 264.)
        );
    }

    #[test]
    fn reverse_drag_respects_bound_screen_at_double_scale() {
        let screen = Screen {
            rect: Rect {
                x: -1000.,
                y: -200.,
                w: 1000.,
                h: 800.,
            },
            id: 7,
            scale: 2.,
            pixels_per_unit: [1., 1.],
        };
        let region = screen
            .selection(point(px(520.), px(90.)), point(px(440.), px(30.)))
            .unwrap();
        assert_eq!(
            (
                region.x,
                region.y,
                region.width,
                region.height,
                region.display
            ),
            (-120., -140., 120., 120., 7)
        );
        assert!(screen
            .selection(point(px(440.), px(90.)), point(px(441.), px(91.)))
            .is_none());
    }

    #[test]
    fn retina_selection_keeps_half_point_edges() {
        let screen = Screen {
            rect: Rect {
                x: 0.,
                y: -200.,
                w: 1440.,
                h: 900.,
            },
            id: 7,
            scale: 1.,
            pixels_per_unit: [2., 2.],
        };
        let region = screen
            .selection(point(px(20.6), px(32.6)), point(px(120.9), px(96.35)))
            .unwrap();
        assert_eq!(
            (region.x, region.y, region.width, region.height),
            (20.5, -167.5, 100.5, 64.)
        );
    }
}
