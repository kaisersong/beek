// BeeK v1.0 — GPUI 重写版
// 选中文本 → 小蜜蜂图标 → 点击翻译 → 弹窗显示（流式增量）
mod appcopy;
mod automation;
mod ax;
mod clipboard;
mod config;
mod eventtap;
mod dialogs;
mod onboarding;
use beek::core::localization;
mod icons;
mod menubar;
mod mouse;
mod popup_selection;
mod macos_runtime;
mod macos_display;
mod translate;
mod update;
mod update_ui;

use ax::{is_url, SelBounds};
use beek::core::mac_selection::{self, Anchor, AppCopyGate, PresentationGate, SelectionGate};
use gpui::*;
use gpui::prelude::FluentBuilder;
use icons::IconKind;
use std::sync::mpsc;
use std::time::{Duration, Instant};

// ---------- 事件 ----------
enum UiEvent {
    ScreenshotTranslate,
    ScreenshotShortcutSettings,
    ShowIcon(SelBounds, String, u64),
    HideIcon,
    /// 点击图标：发起翻译。请求 id 由主循环分配，用于丢弃过期结果。
    StartTranslate(String, SelBounds),
    /// 流式增量
    TranslateChunk(u64, String),
    /// 翻译结束
    TranslateDone(u64, Result<String, String>),
    /// 自检用：走真实复制逻辑把译文写进剪贴板
    CopyResult,
    /// 自检用：在主线程把弹窗挪到指定位置（AppKit 只能在主线程动窗口）
    DragTest(f64, f64),
    ClosePopup,
    /// Bounded, synthetic popup/cache smoke test; assertions run on the main thread.
    PopupCacheProbe { windows: usize, cached: bool, finish: bool },
    // ---- 菜单栏动作（菜单在主线程，但开户/发请求的活儿交给主循环）----
    /// 「设置 API Key…」
    OpenKeySettings,
    OpenOnboarding,
    SetTranslationTarget(config::TargetLanguage),
    SetUiLanguage(config::UiLanguage),
    OnboardingAction(onboarding::Action),
    OnboardingTrialDone(u64,Result<String,String>),
    OpenAutomationSettings,
    AutomationPermissionDone(&'static str, i32),
    OpenCacheSettings,
    OpenTranslationSettings,
    /// 「关于 BeeK」
    OpenAbout,
    /// 「检查更新…」
    CheckUpdate,
    /// 检查更新的结果（None = 仓库还没发布过 release）
    UpdateChecked(Result<Option<update::Release>, String>),
    /// 升级包已下载并解压好：(解压出来的新 app, 版本号)
    UpdatePrepared(std::path::PathBuf, String),
    /// 更新过程中的失败（下载 / 解压 / 替换脚本）
    UpdateFailed(String),
    /// 后台已经下载好更新，交给主线程改菜单提示（AppKit 只能在主线程碰）
    UpdateStaged(String),
}

/// 朗读一个词：用系统自带的 /usr/bin/say，不联网也不需要额外权限。
/// 中文（CJK）用「Tingting」音色，英文用「Samantha」；音色不可用时退回系统默认音色。
fn speak(word: &str) {
    let w = word.trim().to_string();
    if w.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        let voice = if w.chars().any(|c| (c as u32) > 0x2e80) { "Tingting" } else { "Samantha" };
        let with_voice = std::process::Command::new("/usr/bin/say")
            .arg("-v")
            .arg(voice)
            .arg(&w)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if with_voice {
            return;
        }
        let fallback = std::process::Command::new("/usr/bin/say")
            .arg(&w)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if fallback {
            eprintln!("[beek] 朗读 {:?}：{} 音色不可用，已用系统默认音色", w, voice);
        } else {
            eprintln!("[beek] 朗读 {:?} 失败（/usr/bin/say 不可用）", w);
        }
    });
}

/// 进程启动至今的毫秒数，用于日志取证
fn ms(t0: Instant) -> u128 {
    t0.elapsed().as_millis()
}

// ---------- 图标视图 ----------
struct IconView {
    text: String,
    bounds: SelBounds,
    press_seq: u64,
    shown_at: Instant,
    loading: bool,
    hovered: bool,
    pressed: bool,
    /// 上一次绘制用的图标状态，仅用于日志取证（状态切换时才打印）
    last_kind: Option<IconKind>,
    tx: mpsc::Sender<UiEvent>,
}

impl Render for IconView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 用 listener 拿到 &mut self：点击当刻就置位 loading。
        // 如果只靠主循环轮询改状态，双击的第二下会漏进来，发出第二次翻译请求。
        let on_mouse_down = cx.listener(
            |this: &mut IconView,
             ev: &MouseDownEvent,
             _window: &mut Window,
             cx: &mut Context<IconView>| {
                if this.loading || ev.click_count > 1 {
                    return;
                }
                this.loading = true;
                this.pressed = true;
                cx.notify();
                let _ = this.tx.send(UiEvent::StartTranslate(this.text.clone(), this.bounds));
            },
        );
        let on_mouse_up = cx.listener(
            |this: &mut IconView,
             _ev: &MouseUpEvent,
             _window: &mut Window,
             cx: &mut Context<IconView>| {
                if this.pressed {
                    this.pressed = false;
                    cx.notify();
                }
            },
        );
        // hover 需要元素带 id 才会注册命中盒
        let on_hover = cx.listener(
            |this: &mut IconView,
             hovered: &bool,
             _window: &mut Window,
             cx: &mut Context<IconView>| {
                if this.hovered != *hovered {
                    this.hovered = *hovered;
                    cx.notify();
                }
            },
        );

        let kind = if self.loading {
            IconKind::Disabled
        } else if self.pressed {
            IconKind::Pressed
        } else if self.hovered {
            IconKind::Hover
        } else {
            IconKind::Default
        };
        if self.last_kind != Some(kind) {
            eprintln!("[beek] 图标状态切换 → {:?}", kind);
            self.last_kind = Some(kind);
        }

        // 素材是圆形徽标（四角透明），直接铺图标；放大 ICON_ZOOM 后由容器裁掉外圈描边。
        // 注意 img() 的尺寸不吃 pt 换算，必须用 ICON_SIZE * ICON_ZOOM（见 ICON_ZOOM 的推导）。
        div()
            .id("beek-icon")
            .w(px(ICON_SIZE))
            .h(px(ICON_SIZE))
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .child(
                img(kind.render_image(cx))
                    .w(px(ICON_SIZE * ICON_ZOOM))
                    .h(px(ICON_SIZE * ICON_ZOOM))
                    .flex_shrink_0(),
            )
            .on_mouse_down(MouseButton::Left, on_mouse_down)
            .on_mouse_up(MouseButton::Left, on_mouse_up)
            .on_hover(on_hover)
    }
}

// ---------- 弹窗视图 ----------
enum PopupContent {
    Loading,
    Result(String),
    Error(String),
}

struct PopupView {
    content: PopupContent,
    pin: macos_display::PopupPin,
    selection: popup_selection::BodySelection,
    /// Some(词) = 单词模式（词典式详解）：卡片顶部显示「词 + 读音 + 发音图标」
    word: Option<String>,
    /// true = 卡片贴窗口底部。弹窗放在选区上方时用，这样内容变长是向上长，不会压住选区
    anchor_bottom: bool,
    /// 窗口当前高度（卡片用它做高度上限，超出则内部滚动）
    win_h: f32,
    /// 「已复制」提示是否显示中
    copied: bool,
}

impl PopupView {
    fn new(content: PopupContent, word: Option<String>, anchor_bottom: bool, win_h: f32) -> Self {
        Self { content, word, anchor_bottom, win_h, copied: false, pin: Default::default(), selection: Default::default() }
    }

    /// 卡片里要显示的正文
    fn body_text(&self) -> String {
        match &self.content {
            PopupContent::Loading => {
                if self.word.is_some() {
                    localization::tr("查询中…").to_string()
                } else {
                    localization::tr("翻译中…").to_string()
                }
            }
            PopupContent::Result(t) => t.clone(),
            PopupContent::Error(e) => format!("{}{}",localization::tr("翻译失败："),localization::tr(e)),
        }
    }

    /// 单词模式：把「读音：…」那一行从正文里拆出来，返回 (读音, 不含读音行的正文)
    fn pron_and_body(&self) -> (Option<String>, String) {
        match &self.content {
            PopupContent::Result(raw) if self.word.is_some() => translate::split_pron(raw),
            _ => (None, self.body_text()),
        }
    }

    fn can_copy(&self) -> bool {
        matches!(&self.content, PopupContent::Result(raw) if !raw.trim().is_empty())
    }

    /// 复制到剪贴板的内容：单词模式连词和读音一起复制，方便粘到别处
    fn copy_text(&self) -> Option<String> {
        if !self.can_copy() {
            return None;
        }
        let (pron, body) = self.pron_and_body();
        if body.starts_with(self.selection.text.as_ref()) {
            if let Some(selected) = self.selection.selected() { return Some(selected.to_owned()); }
        }
        Some(match (self.word.as_deref(), pron) {
            (Some(w), Some(p)) => format!("{}  {}\n{}", w, p, body),
            (Some(w), None) => format!("{}\n{}", w, body),
            _ => body,
        })
    }

    /// 复制正文到系统剪贴板，并短暂显示「已复制」
    fn copy(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(text) = self.copy_text() else { return false; };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        // 记一下「这次剪贴板是我们自己写的」：剪贴板监听要忽略它，
        // 否则点一次弹窗的复制按钮，会把自己的复制当成用户复制、又弹一个按钮出来
        clipboard::note_own_write();
        self.copied = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            this.update(cx, |this, cx| {
                this.copied = false;
                cx.notify();
            })
            .ok();
        })
        .detach();
        true
    }
}

fn pin_icon(pinned: bool) -> impl IntoElement {
    canvas(|_, _, _| (), move |bounds, _, window, _| {
        let p = |x, y| bounds.origin + point(px(x), px(y));
        let mut path = PathBuilder::stroke(px(1.3));
        path.move_to(p(8., 2.)); path.line_to(p(14., 8.));
        path.line_to(p(12.5, 8.5)); path.line_to(p(10., 8.));
        path.line_to(p(7.5, 11.5)); path.line_to(p(4.5, 8.5));
        path.line_to(p(8., 6.)); path.line_to(p(7.5, 3.5)); path.close();
        path.move_to(p(6., 10.)); path.line_to(p(2., 14.));
        if let Ok(path) = path.build() {
            window.paint_path(path, if pinned { rgb(0x795414) } else { rgb(0x858585) });
        }
    }).size(px(16.))
}

impl Render for PopupView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 单词模式：正文里的「读音：…」那一行抽出来做成标题，不在正文里重复
        let (pron, shown) = self.pron_and_body();
        self.selection.display(shown);
        let text = StyledText::new(self.selection.text.clone()).with_highlights(
            self.selection.selected().map(|_| (self.selection.range(), HighlightStyle {
                background_color: Some(rgb(0xb9d9fc).into()), ..Default::default()
            }))
        );
        let layout = text.layout().clone();
        let index_at = move |pos| layout.index_for_position(pos).unwrap_or_else(|nearest| nearest);
        let down_index = index_at.clone();
        let up_index = index_at.clone();
        let on_up = move |view: &mut PopupView, ev: &MouseUpEvent, _: &mut Window, cx: &mut Context<PopupView>| {
            view.selection.extend(up_index(ev.position));
            view.selection.finish();
            cx.notify();
        };
        let body = div().id("beek-result-body")
            .text_size(px(POPUP_FONT_PT))
            .text_color(if matches!(self.content, PopupContent::Error(_)) {
                rgb(0xcc3333)
            } else if matches!(self.content, PopupContent::Loading) {
                rgb(0x888888)
            } else {
                rgb(0x1f1f1f)
            })
            .when(self.can_copy(), |el| el.focusable().key_context("BeeKResult")
                .cursor(CursorStyle::IBeam)
                .on_mouse_down(MouseButton::Left, cx.listener(move |view, ev: &MouseDownEvent, window, cx| {
                    cx.activate(true);
                    window.activate_window();
                    view.selection.begin(down_index(ev.position), ev.click_count);
                    cx.notify();
                }))
                .on_mouse_move(cx.listener(move |view, ev: &MouseMoveEvent, _, cx| {
                    if ev.pressed_button == Some(MouseButton::Left) && view.selection.extend(index_at(ev.position)) {
                        cx.notify();
                    }
                }))
                .on_mouse_up(MouseButton::Left, cx.listener(on_up.clone()))
                .on_mouse_up_out(MouseButton::Left, cx.listener(on_up))
                .on_action(cx.listener(|view, _: &CopyPopupSelection, _, cx| {
                    if view.selection.selected().is_some() { view.copy(cx); }
                }))
                .on_action(cx.listener(|view, _: &SelectPopupBody, _, cx| {
                    view.selection.all(); cx.notify();
                })))
            .child(text);

        // 发音按钮：点一下用系统语音朗读这个词
        let on_speak = cx.listener(
            |this: &mut PopupView, _ev: &MouseDownEvent, _w: &mut Window, _cx: &mut Context<PopupView>| {
                if let Some(w) = this.word.clone() {
                    speak(&w);
                }
            },
        );
        // 顶部标题行（只有单词模式才有）：词 + 读音 + 发音图标
        // 发音图标紧贴在音标右边（原来甩在卡片最右端，离音标隔着半个卡片），
        // 并且是线描式的：彩色 emoji 跟灰色的音标不是一套视觉语言。
        let header = self.word.clone().map(|w| {
            div()
                .flex()
                .items_center()
                .gap_1()
                .mb(px(8.))
                .child(div().text_lg().font_weight(FontWeight::BOLD).child(w))
                .children(pron.clone().map(|p| div().text_sm().text_color(rgb(0x666666)).child(p)))
                .child(
                    div()
                        .id("beek-speak")
                        .w(px(icons::SPEAK_ICON_PT + 6.))
                        .h(px(icons::SPEAK_ICON_PT + 6.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(5.))
                        .hover(|s| s.bg(rgb(0xe8e8e8)))
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, on_speak)
                        .child(
                            img(icons::speak_outline(cx))
                                .w(px(icons::SPEAK_ICON_PT))
                                .h(px(icons::SPEAK_ICON_PT)),
                        ),
                )
        });

        // 弹窗内点击不做任何事：关闭动作是「点弹窗外部」，
        // 由主循环轮询全局鼠标状态完成（非激活窗口收不到外部点击事件）。
        let on_copy = cx.listener(
            |this: &mut PopupView, _ev: &MouseDownEvent, _w: &mut Window, cx: &mut Context<PopupView>| {
                this.copy(cx);
            },
        );

        let card = div()
            .id("beek-popup")
            .w(px(POPUP_W))
            .max_h(px(self.win_h))
            .overflow_y_scroll()
            .p(px(POPUP_PAD))
            .bg(white())
            .rounded(px(12.))
            .shadow_lg()
            // 顶部拖动条：等于 macOS 原生的窗口拖动区，按住可以拖走整个弹窗
            .child(
                div()
                    .id("beek-drag")
                    .w_full()
                    .h(px(POPUP_DRAG_H))
                    .mb(px(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .window_control_area(WindowControlArea::Drag)
                    .child(
                        div().w(px(16.)).h(px(2.)).rounded(px(1.)).bg(rgb(0xd0d0d0)),
                    ),
            )
            .children(header)
            .child(body)
            .child(
                div()
                    .mt(px(12.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(icons::footer_brand(cx, rgb(0x888888)))
                    .child(div().flex().items_center().gap(px(4.)).child(
                        // 复制按钮：两个叠起来的圆角方框 = 复制图标
                        div()
                            .id("beek-copy")
                            .w(px(20.))
                            .h(px(20.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(5.))
                            .hover(|s| s.bg(rgb(0xe8e8e8)))
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, on_copy)
                            .child(icons::copy_outline(self.copied && self.can_copy())),
                    ).child(div().id("beek-pin").size(px(22.)).flex().items_center().justify_center()
                        .rounded(px(5.)).cursor_pointer()
                        .when(self.pin.is_pinned(), |s| s.bg(rgb(0xf6e8c5)))
                        .hover(|s| s.bg(rgb(0xece7dc)))
                        .on_click(cx.listener(|view, _, window, cx| { view.pin.toggle(window); cx.notify(); }))
                        .child(pin_icon(self.pin.is_pinned())))),
            );

        // 放在选区上方时把卡片贴到窗口底部：窗口顶端固定，高度变大时卡片向上长
        let mut root = div().w(px(POPUP_W)).h_full().flex().flex_col();
        if self.anchor_bottom {
            root = root.justify_end();
        }
        root.child(card)
    }
}

// ---------- 窗口管理 ----------
/// 图标窗口边长（点）= 悬浮按钮可见圆的直径。
/// 32pt → 16pt（半数）后用户反馈偏小，再放大 50%：16 × 1.5 = 24pt。
const ICON_SIZE: f32 = icons::SELECTION_BUTTON_PT;
/// 图标与选区边缘的间距（点）：0 = 紧贴选区上沿
const ICON_GAP: f32 = 0.;
/// 绘制时把素材放大一点再裁掉外圈，看起来就是「没有边框」。
///
/// 素材是 64x64 的圆形徽标，不透明的圆只占 x=3..61，也就是左右各 3/64 = 4.6875% 是
/// 透明/半透明的抗锯齿边，贴在浅色背景上就是用户看到的那圈「边框」。
/// 取 Z 使得「放大后被容器裁掉的边」正好等于这 4.6875%：
///   (1 - 1/Z) / 2 = 0.046875  →  Z = 1 / 0.90625 = 1.103448…
/// 于是容器的 16pt 正好等于完整的圆，边缘的抗锯齿被裁掉，圆本身一点不糊、也不被切。
const ICON_ZOOM: f32 = icons::SELECTION_CROP_ZOOM;
/// 窗口距离屏幕边缘的最小留白（点）
const SCREEN_MARGIN: f32 = 8.;
/// 弹窗与选区的间距（点）
const POPUP_GAP: f32 = 8.;
/// 弹窗宽度（点）
const POPUP_W: f32 = beek::core::appearance::POPUP_W;
/// 弹窗内边距（点）
const POPUP_PAD: f32 = beek::core::appearance::POPUP_PAD;
/// 译文正文字号（pt）：对齐「备忘录」的标准正文大小（13pt）。
/// 之前用 text_base（1rem = 16pt）明显偏大，读一段译文像在看标题。
const POPUP_FONT_PT: f32 = beek::core::appearance::POPUP_FONT_PT;
/// 弹窗高度上限（点）：内容超过就内部滚动
const POPUP_MAX_H: f32 = beek::core::appearance::POPUP_MAX_H;
/// 打开时的起始高度（点）：只用于决定放上方还是下方，随后立刻按内容量准
const POPUP_MIN_H: f32 = 92.;
/// 页脚高度（点）：一行提示 + 复制按钮
const POPUP_FOOTER_H: f32 = 22.;
/// 顶部拖动条高度（点）
const POPUP_DRAG_H: f32 = beek::core::appearance::POPUP_DRAG_H;
/// 决定「放下方还是上方」时要求的最小可用高度（点）：
/// 只要下方还有这么多空间就优先放下方（不够才转上方）
const POPUP_MIN_USABLE: f32 = 80.;

fn global_rect(b: SelBounds) -> beek::core::display_geometry::Rect {
    beek::core::display_geometry::Rect { x:b.x, y:b.y, w:b.w, h:b.h }
}

/// AX 返回的就是「显示器左上角为原点、y 轴向下」的屏幕坐标，和 GPUI 的窗口坐标系一致，
/// 所以这里只做 f64→f32，**不能翻转 y**。
///
/// 实测（BEEK_AX_PROBE 探针，TextEdit）：文本区 AXPosition=(181,134)、AXSize=(656,384)，
/// 与窗口工具读到的同一元素 frame（左上原点）逐值相等；第一行 5 个字符的
/// AXBoundsForRange = (191, 134, 33.1, 13)，y=134 正是第一行的上沿。
/// 早期版本按「Cocoa 左下原点」翻转，导致图标和弹窗被镜像到选区上方近一个屏高的位置。
/// 返回 (left, top, width, height)，单位为逻辑点。
fn gpui_rect(b: SelBounds, _display_h: f32) -> (f32, f32, f32, f32) {
    (b.x as f32, b.y as f32, b.w as f32, b.h as f32)
}

fn close_window<V: Render>(cx: &mut AsyncApp, slot: &mut Option<WindowHandle<V>>) {
    if let Some(w) = slot.take() {
        let _ = w.update(cx, |_view, window, _vcx| window.remove_window());
    }
}

// The UI owns the actual global frame, including AppKit's Dock/menu constraints.
static VISIBLE_ICON_RECT: std::sync::Mutex<Option<SelBounds>> = std::sync::Mutex::new(None);
fn visible_icon_rect() -> Option<SelBounds> { *VISIBLE_ICON_RECT.lock().unwrap_or_else(|e|e.into_inner()) }
fn close_icon_window(cx:&mut AsyncApp,slot:&mut Option<WindowHandle<IconView>>) {
    *VISIBLE_ICON_RECT.lock().unwrap_or_else(|e|e.into_inner())=None;
    close_window(cx,slot);
}

fn expire_icon_window(
    cx: &mut AsyncApp,
    slot: &mut Option<WindowHandle<IconView>>,
    gate: &mut PresentationGate,
) {
    let expired = slot.as_ref().and_then(|w| w.update(cx, |view, _, _| {
        beek::core::policy::selection_button_expired(view.shown_at.elapsed().as_millis(), view.loading)
            .then(|| (view.press_seq, view.text.clone()))
    }).ok().flatten());
    if let Some((press, text)) = expired {
        // AX may temporarily lose and recover this selection after the timeout.
        // Only a new gesture or changed text may show another button.
        gate.consume(press, &text);
        close_icon_window(cx, slot);
    }
}

fn open_icon_window(
    cx: &mut AsyncApp,
    b: SelBounds,
    text: String,
    press_seq: u64,
    tx: mpsc::Sender<UiEvent>,
) -> Option<WindowHandle<IconView>> {
    let screen = macos_display::screen_at(global_rect(b));
    let display_id = cx.update(|app| app.displays().into_iter().find(|d|u32::from(d.id())==screen.id).map(|d|d.id())).ok().flatten();
    let r = icon_rect_for(&b);
    let (x,y) = (r.x as f32,r.y as f32);
    eprintln!("[beek] 图标窗口位置：({x:.0}, {y:.0})，显示器 {}",screen.id);
    let opened = cx.open_window(
        WindowOptions {
            display_id,
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(x-screen.bounds.x as f32), px(y-screen.bounds.y as f32)),
                size: size(px(ICON_SIZE), px(ICON_SIZE)),
            })),
            titlebar: None,
            kind: WindowKind::PopUp,
            focus: false,
            show: true,
            is_movable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        |window, cx| {
            macos_display::position_window(window,x as f64,y as f64);
            cx.new(|_cx| IconView {
                text,
                bounds: b,
                press_seq,
                shown_at: Instant::now(),
                loading: false,
                hovered: false,
                pressed: false,
                last_kind: None,
                tx,
            })
        },
    )
    .ok();
    if let Some(win)=opened.as_ref() {
        let actual=win.update(cx,|_,w,_|macos_display::window_rect(w)).ok().flatten();
        *VISIBLE_ICON_RECT.lock().unwrap_or_else(|e|e.into_inner())=actual.map(|r|SelBounds{x:r.x,y:r.y,w:r.w,h:r.h});
    }
    opened
}

/// 弹窗矩形与选区矩形是否相交（同一坐标系，左上原点、y 向下）
fn overlaps(ax: f32, ay: f32, aw: f32, ah: f32, bx: f32, by: f32, bw: f32, bh: f32) -> bool {
    ax < bx + bw && bx < ax + aw && ay < by + bh && by < ay + ah
}

/// 弹窗摆放：优先选区下方；下方放不下就放上方；两边都放不下时往空间更大的一侧靠。
/// 关键是不能靠 clamp 把弹窗往上顶——那会让弹窗盖住选中的词。
///
/// 返回 (x, y, 说明, 高度上限, 是否锚底)。
/// GPUI 只能改窗口尺寸、不能移动窗口，所以：
///   放下方 → 窗口顶固定在选区下方，高度随内容向下长；
///   放上方 → 窗口顶固定在「选区上方 - 高度上限」，卡片贴窗口底部，内容向上长，绝不压选区。
fn popup_placement(
    dw: f32,
    dh: f32,
    sx: f32,
    sy: f32,
    sh: f32,
    want_h: f32,
) -> (f32, f32, &'static str, f32, bool) {
    let x = sx.clamp(
        SCREEN_MARGIN,
        (dw - POPUP_W - SCREEN_MARGIN).max(SCREEN_MARGIN),
    );
    let room_below = dh - SCREEN_MARGIN - (sy + sh + POPUP_GAP);
    let room_above = sy - POPUP_GAP - SCREEN_MARGIN;
    if room_below >= want_h {
        (
            x,
            sy + sh + POPUP_GAP,
            "下方",
            room_below.min(POPUP_MAX_H),
            false,
        )
    } else if room_above >= want_h {
        let h = room_above.min(POPUP_MAX_H);
        (x, sy - POPUP_GAP - h, "上方", h, true)
    } else if room_below >= room_above {
        (
            x,
            sy + sh + POPUP_GAP,
            "下方（空间不足）",
            room_below.min(POPUP_MAX_H),
            false,
        )
    } else {
        let h = room_above.min(POPUP_MAX_H);
        (x, sy - POPUP_GAP - h, "上方（空间不足）", h, true)
    }
}

/// 弹窗几何（逻辑点，屏幕左上原点）
#[derive(Clone, Copy, Debug)]
struct PopupGeom {
    x: f32,
    y: f32,
    /// 窗口允许的最大高度
    max_h: f32,
    /// 卡片贴窗口底部（放在选区上方时）
    anchor_bottom: bool,
    /// 显示器高度，用于换算 Cocoa 坐标
    dh: f32,
    /// 卡片当前高度（按内容量出来的）
    card_h: f32,
    /// 放上方还是下方（日志用）
    side: &'static str,
}

impl PopupGeom {
    /// 窗口被用户拖走之后，几何记录必须跟上：窗口位置变了，
    /// 卡片在里面的相对位置（anchor_bottom 等）没变，所以只有 x/y 跟着改。
    fn with_origin(&self, x: f32, y: f32) -> PopupGeom {
        PopupGeom { x, y, ..*self }
    }

    /// 窗口当前应有的高度
    fn win_h(&self) -> f32 {
        if self.anchor_bottom {
            self.max_h
        } else {
            self.card_h.min(self.max_h)
        }
    }

    /// 卡片矩形（Cocoa 坐标，左下原点），用于「点击弹窗外部关闭」。
    /// 用卡片而不是窗口：放上方时窗口里有透明空白区，点那里也算「弹窗外部」。
    fn card_cocoa(&self) -> (f64, f64, f64, f64) {
        let card_top = if self.anchor_bottom {
            self.y + self.win_h() - self.card_h
        } else {
            self.y
        };
        (
            self.x as f64,
            (self.dh - (card_top + self.card_h)) as f64,
            POPUP_W as f64,
            self.card_h as f64,
        )
    }
}

/// 一段文本在给定宽度、字号下的高度（pt）。
/// 注意 shape_text 是按段落返回 WrappedLine 的，折行数藏在它内部的 wrap_boundaries 里，
/// 所以必须用 WrappedLine::size(line_height)（= line_height ×（折行数+1））来量，
/// 直接数 lines.len() 只会得到段落数（单段落永远是 1）。
fn text_height(
    window: &Window,
    text: &str,
    font_size: f32,
    line_height: f32,
    width: f32,
) -> f32 {
    let style = window.text_style();
    let mut f = font(style.font_family.clone());
    f.weight = style.font_weight;
    f.style = style.font_style;
    let runs = [TextRun {
        len: text.len(),
        font: f,
        color: style.color,
        background_color: None,
        underline: None,
        strikethrough: None,
    }];
    match window.text_system().shape_text(
        text.to_string().into(),
        px(font_size),
        &runs,
        Some(px(width)),
        None,
    ) {
        Ok(lines) => lines
            .iter()
            .map(|l| f32::from(l.size(px(line_height)).height))
            .sum::<f32>()
            .max(line_height),
        // 度量失败时按字符宽度粗略估：CJK 按 1em、其他按 0.5em 算
        Err(_) => {
            let em: f32 = text
                .chars()
                .map(|c| if (c as u32) > 0x2e80 { 1.0 } else { 0.5 })
                .sum();
            ((em * font_size) / width.max(1.)).ceil().max(1.) * line_height
        }
    }
}

/// 卡片应有的高度（pt）：内边距 + 拖动条 + 正文 + 页脚
fn card_height(window: &Window, view: &PopupView) -> f32 {
    let style = window.text_style();
    let rem = window.rem_size();
    let win_base = f32::from(style.font_size.to_pixels(rem));
    let lh = f32::from(style.line_height_in_pixels(rem));
    // 行高比沿用窗口默认样式的：正文自己定了字号（POPUP_FONT_PT），但行高比不变
    let unit = if win_base > 0. { lh / win_base } else { 1.2 };
    // 正文实际字号是 POPUP_FONT_PT（render 里的 text_size），量高度必须用同一个值
    let base = POPUP_FONT_PT;
    let text_w = POPUP_W - POPUP_PAD * 2.;
    // 单词模式：正文里的「读音：…」那一行会显示在标题里，量高度时要先把它拆出去，
    // 否则会多算一行
    let body = view.pron_and_body().1;
    let body_h = text_height(window, &body, base, base * unit, text_w);
    // 单词模式顶部多一行「词 + 读音」（text_lg = 1.125rem，下边距 8）
    let head_h = match view.word.as_deref() {
        // 标题里的词用 text_lg = 1.125rem，跟正文不是一个号，所以按 rem 基准量
        Some(w) => {
            let head_base = win_base * 1.125;
            text_height(window, w, head_base, head_base * unit, text_w) + 8.
        }
        None => 0.,
    };
    if std::env::var("BEEK_DEBUG").is_ok() {
        eprintln!(
            "[beek] 高度度量：正文 {:.0}pt（正文 {} 字符，宽 {:.0}，行高系数 {:.2}）",
            body_h,
            body.chars().count(),
            text_w,
            unit
        );
    }
    (POPUP_PAD + POPUP_DRAG_H + 6. + head_h + body_h + 12. + POPUP_FOOTER_H + POPUP_PAD).ceil() + 2.
}

/// 顶部拖动条（≡）在 Cocoa 坐标里可以被按住拖动的区域：
/// 卡片最上面「内边距 + 拖动条」那一条，整宽。
/// 做成纯函数是为了让自检能直接断言，不用真的动鼠标。
fn drag_handle_cocoa(geom: &PopupGeom) -> (f64, f64, f64, f64) {
    let (cx, cy, cw, ch) = geom.card_cocoa();
    let top = cy + ch;
    let h = (POPUP_PAD + POPUP_DRAG_H) as f64;
    (cx, top - h, cw, h)
}

/// 这次采样是否要「开始拖动弹窗」：上一刻没按、这一刻按下，且按在拖动条上。
/// 和 should_close_on_press 一样只在「空 → 按下」那一下成立，所以按住不放不会反复触发。
fn drag_starts(prev_buttons: i64, cur_buttons: i64, mx: f64, my: f64, handle: (f64, f64, f64, f64)) -> bool {
    if prev_buttons != 0 || cur_buttons == 0 {
        return false;
    }
    let (x, y, w, h) = handle;
    mx >= x && mx <= x + w && my >= y && my <= y + h
}

/// 是否应当因为「在弹窗外部按下鼠标」而关闭弹窗。
/// prev/cur 是前后两次采样的按键掩码：只有「空 → 按下」才算一次新点击，
/// 这样打开弹窗时那次还没松开的按下不会立刻把弹窗关掉。
/// rect 与 mx/my 都在 Cocoa 屏幕坐标系（左下原点、y 向上）。
fn should_close_on_press(
    prev_buttons: i64,
    cur_buttons: i64,
    mx: f64,
    my: f64,
    rect: (f64, f64, f64, f64),
) -> bool {
    if prev_buttons != 0 || cur_buttons == 0 {
        return false;
    }
    let (x, y, w, h) = rect;
    let inside = mx >= x && mx <= x + w && my >= y && my <= y + h;
    !inside
}

fn open_popup_window(
    cx: &mut AsyncApp,
    content: PopupContent,
    b: SelBounds,
    word: Option<String>,
) -> Option<(WindowHandle<PopupView>, PopupGeom)> {
    let screen = macos_display::screen_at(global_rect(b));
    let display_id = cx.update(|app| app.displays().into_iter().find(|d|u32::from(d.id())==screen.id).map(|d|d.id())).ok().flatten();
    let (dw,screen_h) = (screen.bounds.w as f32,screen.bounds.h as f32);
    let dh = macos_display::primary_height() as f32;
    let (sx,sy,sw,sh) = gpui_rect(b,dh);
    let (local_x,local_y,side,max_h,anchor_bottom) = popup_placement(dw,screen_h,
        sx-screen.bounds.x as f32,sy-screen.bounds.y as f32,sh,POPUP_MIN_USABLE);
    let (x,y) = (local_x+screen.bounds.x as f32,local_y+screen.bounds.y as f32);
    let win_h = if anchor_bottom { max_h } else { POPUP_MIN_H };
    let hit = overlaps(sx, sy, sw, sh, x, y, POPUP_W, win_h);
    eprintln!(
        "[beek] 弹窗位置：({:.0}, {:.0}) {}，选区=({:.0}, {:.0}, {:.0}x{:.0})，压住选区={}，高度上限={:.0}，锚底={}（显示区 {:.0}x{:.0}）",
        x, y, side, sx, sy, sw, sh, hit, max_h, anchor_bottom, dw, dh
    );
    let geom = PopupGeom {
        x,
        y,
        max_h,
        anchor_bottom,
        dh,
        card_h: win_h,
        side,
    };
    cx.open_window(
        WindowOptions {
            display_id,
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(local_x), px(local_y)),
                size: size(px(POPUP_W), px(win_h)),
            })),
            titlebar: None,
            kind: WindowKind::PopUp,
            focus: false,
            show: true,
            is_movable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        move |window, cx| {
            macos_display::position_window(window,x as f64,y as f64);
            cx.new(|_| PopupView::new(content, word, anchor_bottom, win_h))
        },
    )
    .ok()
    .map(|w| (w, geom))
}

/// 按当前内容重算卡片高度、必要时调整窗口尺寸，返回更新后的几何
fn sync_popup_geometry(
    cx: &mut AsyncApp,
    win: &WindowHandle<PopupView>,
    geom: PopupGeom,
) -> PopupGeom {
    let mut out = geom;
    if let Ok(g) = win.update(cx, |view, window, vcx| {
        let mut g = geom;
        g.card_h = card_height(window, view);
        let win_h = g.win_h();
        let cur_h = f32::from(window.bounds().size.height);
        if (win_h - cur_h).abs() > 0.5 {
            window.resize(size(px(POPUP_W), px(win_h)));
            eprintln!(
                "[beek] 弹窗高度：{:.0} → {:.0}（卡片 {:.0}，上限 {:.0}，{}）",
                cur_h, win_h, g.card_h, g.max_h, g.side
            );
        }
        macos_display::position_window(window,g.x as f64,g.y as f64);
        if let Some(actual)=macos_display::window_rect(window) { g.x=actual.x as f32;g.y=actual.y as f32; }
        view.win_h = win_h;
        vcx.notify();
        g
    }) {
        out = g;
    }
    out
}

/// 图标锚点。AX 直接给出的 range 矩形直接用；只有退化成「元素框」时才另做判断：
/// 元素框可能很大（整块文档区），把图标放在它的左上角同样会离选区很远。
/// 这时如果鼠标还在元素框里，说明用户刚用鼠标选的词 —— 用鼠标位置当锚点最接近真相。
/// 图标锚点：
/// - AX 给的矩形和「刚按下的鼠标点」位置一致（<120pt）→ 用 AX 的，更精确
/// - 差得很远 → 信鼠标。云之家这类应用会把选中文本挂在一个大容器上，
///   容器自己的矩形（或退化成元素框的左上角）离真正的选区几百像素，
///   而鼠标按下的那个点就是用户实际选中的地方（实测：选区在 y≈800，容器却在 y≈150）
/// - 没有鼠标动作（键盘选词）→ 用 AX 矩形；矩形退化时用元素框兜底
/// 把「某个点」变成图标锚点：以它为中心、宽=一个图标、高=一行，并整体上移一行。
/// 图标是按「右边缘对齐锚点 + 上方留 POPUP_GAP」摆放的，所以图标最终落在该点所在**那一行的上方**。
/// 若只上移 POPUP_GAP，而点位落在行中间，图标就会压住选中那行（Chrome 实测过）。
/// 图标窗口实际占用的矩形（与 open_icon_window 的摆放规则一致：锚点上方、右边缘对齐）。
/// 用来判断「这次按下是不是点在图标上」——点在图标上不能把兜底选区清掉，
/// 否则按下的一瞬间图标就被收走，点不动。
fn icon_rect_for(anchor: &SelBounds) -> SelBounds {
    let a = global_rect(*anchor);
    let screen = macos_display::screen_at(a);
    let r = beek::core::display_geometry::icon_rect(screen.bounds,a,ICON_SIZE as f64,ICON_GAP as f64,SCREEN_MARGIN as f64);
    SelBounds {x:r.x,y:r.y,w:r.w,h:r.h}
}

fn anchor_at(px: f64, py: f64) -> SelBounds {
    const LINE_PT: f64 = 18.;
    SelBounds {
        x: px - ICON_SIZE as f64 / 2.,
        y: py - LINE_PT,
        w: ICON_SIZE as f64,
        h: LINE_PT,
    }
}

/// 图标锚点。只有「元素自己给出的 range 矩形」完全可信；其余（元素框 / 拿不到矩形 / 窗口占位）
/// 都要靠鼠标来定位，按可靠性依次取：
///   1. 刚按下的点（最准；但双击的按下/抬起只隔几十毫秒，50ms 轮询可能漏掉）
///   2. **决定弹按钮这一刻的鼠标位置**（用户刚选完词，指针基本还在选区上；兜住上面漏掉的情况）
/// 都没有才退回 AX 给的那个不可信矩形（会落在元素左上角，也就是之前「图标飘到角落」的现象）。
fn anchor_for(
    bounds: &SelBounds,
    source: &str,
    press: Option<(Instant, (f64, f64))>,
    pointer: (f64, f64),
) -> (SelBounds, &'static str) {
    let press = press.filter(|(at, _)| at.elapsed() < Duration::from_secs(3)).map(|(_, p)| p);
    match mac_selection::anchor(source, (bounds.x, bounds.y), press, Some(pointer)) {
        Anchor::Selection => (*bounds, if matches!(source, "element" | "parent" | "tree" | "webarea" | "at-position" | "at-position-parent") { "ax" } else { "soft" }),
        Anchor::Press(x, y) => (anchor_at(x, y), "mouse"),
        Anchor::Pointer(x, y) => (anchor_at(x, y), "pointer"),
    }
}

/// 纯函数自检：元素框退化时的锚点选择。
/// 这是云之家那类「AX 很薄」的应用里图标飘走的根因所在，所以要能断言。
fn anchor_selftest() {
    let now = Instant::now();
    // 云之家真实数据：元素框 x=386 y=149（被截断成 40x20），用户实际在 (420,838) 划词
    let element_frame = SelBounds { x: 386., y: 149., w: 40., h: 20. };
    let range_rect = SelBounds { x: 231., y: 173., w: 33., h: 13. };
    let cases: [(&str, SelBounds, &str, Option<(Instant, (f64, f64))>, (f64, f64), &str); 5] = [
        // 云之家场景：元素框离鼠标 600+，信鼠标
        (
            "元素框 + 鼠标在别处（云之家）",
            element_frame,
            "element-frame",
            Some((now, (420., 838.))),
            (420., 838.),
            "mouse",
        ),
        // 键盘选词（很久没按鼠标）→ 用元素框兜底
        // 没抓到按下点（双击漏采样），但当前指针还在选区上 → 用指针
        (
            "元素框 + 只有当前指针",
            element_frame,
            "element-frame",
            None,
            (420., 838.),
            "pointer",
        ),
        // 正常应用：AX 矩形就在鼠标位置附近 → 用 AX 的（更精确）
        (
            "range 矩形 + 鼠标就在附近",
            range_rect,
            "element",
            Some((now, (240., 180.))),
            (240., 180.),
            "ax",
        ),
        // 可信的 AX 选区不能被一次无关的 Dock 点击重新定位
        (
            "range 矩形 + 鼠标在 Dock（仍信选区）",
            range_rect,
            "element",
            Some((now, (900., 900.))),
            (900., 900.),
            "ax",
        ),
        // 没有鼠标信息（例如启动后第一次键盘选词）→ 用 AX 矩形
        ("range 矩形 + 无鼠标信息", range_rect, "element", None, (240., 180.), "ax"),
    ];
    let mut ok = true;
    for (name, b, source, press, pointer, want) in cases {
        let (_, got) = anchor_for(&b, source, press, pointer);
        if got != want {
            ok = false;
            eprintln!("[自检] 锚点判定失败：{} → {}（期望 {}）", name, got, want);
        }
    }
    eprintln!(
        "[自检] 图标锚点 {} 例：{}（ax=AX 矩形；mouse=刚按下的点；element-frame=元素框兜底）",
        cases.len(),
        if ok { "全部通过" } else { "有失败" }
    );
    // 图标矩形必须落在锚点上方，且与锚点同宽中心对齐（点图标不能被误判成「点了别处」）
    let a = anchor_at(400., 600.);
    let r = icon_rect_for(&a);
    let ok_rect = (r.y + r.h) <= a.y && (r.x + r.w) == (a.x + a.w);
    eprintln!(
        "[自检] 图标矩形：锚点 ({:.0},{:.0} {:.0}x{:.0}) → 图标 ({:.0},{:.0} {:.0}x{:.0})，在锚点上方={} → {}",
        a.x, a.y, a.w, a.h, r.x, r.y, r.w, r.h, ok_rect,
        if ok_rect { "通过" } else { "失败" }
    );
}

// ---------- 鼠标跟踪线程 ----------
//
// 为什么单独开一个线程：AX 查询一次可能要上百毫秒（要走树），如果在 AX 线程里顺带采样
// 鼠标，双击那种几十毫秒的按下/抬起就会掉进 AX 查询的空档里，永远采不到
// （「刚做过划词动作」这个前置条件因此不成立，剪贴板兜底和鼠标锚点全部失效）。
// NSEvent 读按键是纯内存操作，5ms 一次的开销可以忽略。
#[derive(Default)]
struct MouseTrack {
    /// 最近一次「按下」的时间与位置（屏幕左上原点）
    press: Option<(Instant, (f64, f64))>,
    /// 最近一次「松开」的时间
    release: Option<Instant>,
    /// 当前是否按着
    down: bool,
    /// 按下期间指针是否移动过（拖动选词）
    moved: bool,
    /// 上一次「按下」的时间，用来识别双击
    last_press_at: Option<Instant>,
    last_press_pos: Option<(f64, f64)>,
    /// Every press invalidates candidates belonging to the previous interaction.
    press_seq: u64,
    /// 最近一次「像划词」的手势（双击或拖动）的时间
    gesture: Option<Instant>,
}

static MOUSE_TRACK: std::sync::OnceLock<std::sync::Mutex<MouseTrack>> = std::sync::OnceLock::new();

fn mouse_track() -> &'static std::sync::Mutex<MouseTrack> {
    MOUSE_TRACK.get_or_init(|| std::sync::Mutex::new(MouseTrack::default()))
}

fn spawn_mouse_tracker() {
    std::thread::spawn(|| {
        let mut prev: i64 = 0;
        loop {
            let _pool = macos_runtime::AutoreleasePool::new();
            let (_, _, buttons) = mouse::state();
            if buttons != prev {
                let now = Instant::now();
                let pos = mouse::position_topleft();
                let mut t = mouse_track().lock().unwrap();
                if prev == 0 && buttons != 0 {
                    // 按下：记位置，并用上一次按下的时间判断是不是双击
                    let double = buttons == 1 && t.last_press_at.zip(t.last_press_pos)
                        .map(|(at, previous)| mac_selection::double_click(now.duration_since(at).as_millis(), previous, pos))
                        .unwrap_or(false);
                    t.press_seq += 1;
                    t.gesture = None;
                    t.press = Some((now, pos));
                    t.moved = false;
                    if double {
                        t.gesture = Some(now);
                    }
                    t.last_press_at = (buttons == 1).then_some(now);
                    t.last_press_pos = (buttons == 1).then_some(pos);
                } else if prev != 0 && buttons == 0 {
                    // 松开：拖动过也算划词手势
                    if t.moved && prev == 1 {
                        t.gesture = Some(now);
                    }
                    t.release = Some(now);
                }
                t.down = buttons != 0;
                prev = buttons;
            } else if buttons != 0 {
                // 按住期间看指针有没有动（拖动选词）
                let start = mouse_track().lock().unwrap().press.map(|(_, p)| p);
                if let Some((px, py)) = start {
                    let (x, y) = mouse::position_topleft();
                    if (x - px).abs() > 3. || (y - py).abs() > 3. {
                        mouse_track().lock().unwrap().moved = true;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    });
}

/// 刚发生过一次「像划词」的手势（双击或拖动，2 秒内）
fn gesture_recent(track: &MouseTrack) -> bool {
    track
        .gesture
        .map(|at| at.elapsed() < Duration::from_secs(2))
        .unwrap_or(false)
}

fn show_update_prompt(slot: &mut Option<update_ui::Prompt>, plan: update_ui::Plan) {
    let prompt = update_ui::Prompt::new(plan);
    prompt.show();
    *slot = Some(prompt);
}
fn reset_update_hint() {
    if let Some(staged) = update::staged() {
        menubar::set_update_hint(&localization::message("更新到 v{}（退出后生效）", &[&staged.version]));
    } else { menubar::set_update_hint(localization::tr("检查更新…")); }
}
fn prepare_manual_update(tx: mpsc::Sender<UiEvent>, release: update::Release) {
    let failure_tx = tx.clone();
    if let Err(error) = std::thread::Builder::new().name("beek-update-download".into()).spawn(move || {
        let event = match update::prepare(&release) {
            Ok(app) => UiEvent::UpdatePrepared(app, release.version),
            Err(error) => UiEvent::UpdateFailed(error),
        };
        let _ = tx.send(event);
    }) { let _ = failure_tx.send(UiEvent::UpdateFailed(error.to_string())); }
}

// ---------- 自动检查更新（对应 electron-updater 的 autoDownload）----------
//
// 策略照 xiaok desktop：后台自动下载，但**不打断你** ——
//   · 下载完只把菜单里的「检查更新…」改成「更新到 vX（退出后生效）」
//   · 退出 BeeK 时静默把 bundle 换掉（不重新拉起），下次启动就是新版本
//   · 想立刻生效就点那个菜单项（走原来的「下载并更新」，会重启）
fn spawn_auto_update(tx: mpsc::Sender<UiEvent>) {
    std::thread::spawn(move || {
        // 启动后先等一会儿：别和启动阶段的 AX / 菜单初始化抢时间
        std::thread::sleep(Duration::from_secs(10));
        loop {
            if config::load().auto_update {
                match update::check() {
                    Ok(Some(rel)) if update::is_newer(&rel.version, update::CURRENT_VERSION) => {
                        if update::staged().map(|s| s.version) == Some(rel.version.clone()) {
                            eprintln!("[beek] 自动更新：v{} 已经下载好了，等下次启动", rel.version);
                        } else {
                            eprintln!("[beek] 自动更新：发现 v{}，开始后台下载", rel.version);
                            match update::prepare(&rel) {
                                Ok(app) => match update::stage(&rel, &app) {
                                    Ok(_) => {
                                        eprintln!(
                                            "[beek] 自动更新：v{} 已下载完成 → 退出 BeeK 时安装",
                                            rel.version
                                        );
                                        menubar::set_update_hint(&localization::message("更新到 v{}（退出后生效）", &[&rel.version]));
                                        let _ = tx.send(UiEvent::UpdateStaged(rel.version.clone()));
                                    }
                                    Err(e) => eprintln!("[beek] 自动更新：暂存失败：{}", e),
                                },
                                Err(e) => eprintln!("[beek] 自动更新：下载失败：{}", e),
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(e) => eprintln!("[beek] 自动更新：检查失败（{}），下次再试", e),
                }
            }
            // 每 6 小时看一次
            std::thread::sleep(Duration::from_secs(6 * 3600));
        }
    });
}

// ---------- AX 监控后台线程 ----------
fn spawn_ax_monitor(tx: mpsc::Sender<UiEvent>) {
    std::thread::spawn(move || {
        let debug = std::env::var("BEEK_DEBUG").is_ok();
        let mut trusted = unsafe { accessibility_sys::AXIsProcessTrusted() };
        let mut ticks: u64 = 0;
        let mut last = String::new();
        let mut stable_since: Option<Instant> = None;
        let mut icon_shown = false;
        // 鼠标状态全部来自独立的跟踪线程（见 spawn_mouse_tracker）
        let mut handled_release: Option<Instant> = None;
        // 剪贴板兜底得到的选区。AX 一直看不到它，所以必须自己记着，
        // 否则下一 tick 的「AX 没有选区」分支会立刻把图标收掉（实测：按钮一闪就没）。
        // (文本, 锚点, 图标矩形, 时间)
        let mut clip_selection: Option<(String, SelBounds, SelBounds, Instant)> = None;
        // 剪贴板监听（方案 A）：只认「用户自己复制」造成的变化
        let mut last_clip_count = clipboard::change_count();
        let mut gate = SelectionGate::default();
        let mut icon_rect: Option<SelBounds> = None;
        let mut observed_press = 0;
        let mut observed_owner = None;
        let mut observed_bundle = String::new();
        let mut app_copy_gate = AppCopyGate::default();
        loop {
            std::thread::sleep(Duration::from_millis(50));
            let _pool = macos_runtime::AutoreleasePool::new();
            ticks += 1;
            let (last_press, gesture, press_seq, down) = {
                let t = mouse_track().lock().unwrap();
                (t.press, !t.down && gesture_recent(&t), t.press_seq, t.down)
            };
            // Leave our button alive through mouse-up so its normal click handler can run.
            if icon_shown && down && last_press.map(|(_, (x, y))| visible_icon_rect().or(icon_rect).map(|r|
                x >= r.x - 2. && x <= r.x + r.w + 2. && y >= r.y - 2. && y <= r.y + r.h + 2.
            ).unwrap_or(false)).unwrap_or(false) {
                continue;
            }
            if press_seq != observed_press {
                observed_press = press_seq;
                clip_selection = None;
            }
            // 只有「双击 / 拖动」这种像划词的手势才考虑走剪贴板兜底。
            // 普通单击也发 ⌘C 会把用户刚复制的东西（例如截图）覆盖掉，实测踩过。
            #[allow(unused_mut)]
            let mut pending_selection_check = {
                let t = mouse_track().lock().unwrap();
                match t.gesture {
                    Some(at)
                        if !t.down && Some(at) != handled_release
                            && at.elapsed() < Duration::from_millis(1200) =>
                    {
                        Some(at)
                    }
                    _ => None,
                }
            };
            // 用户又开始一次新的点击 → 上一轮的剪贴板选区作废（否则按钮不会消失）；
            // 但点在图标本身上不算（否则按下的瞬间图标就被收走，点不动）
            if mouse_track().lock().unwrap().down {
                let on_icon = mouse_track()
                    .lock()
                    .unwrap()
                    .press
                    .map(|(_, (px, py))| {
                        clip_selection
                            .as_ref()
                            .map(|(_, _, rect, _)| {
                                px >= rect.x - 2.
                                    && px <= rect.x + rect.w + 2.
                                    && py >= rect.y - 2.
                                    && py <= rect.y + rect.h + 2.
                            })
                            .unwrap_or(false)
                    })
                    .unwrap_or(false);
                if !on_icon {
                    clip_selection = None;
                }
            }
            if !trusted {
                // 未授权时不做无意义的 AX 轮询；每 2 秒复查一次授权状态
                if ticks % 40 == 0 {
                    trusted = unsafe { accessibility_sys::AXIsProcessTrusted() };
                    if trusted {
                        eprintln!(
                            "[beek] 辅助功能权限已生效：开始取词（若选中文字仍无反应，请点菜单栏「重新启动 BeeK」）"
                        );
                    }
                }
                continue;
            }
            // 文本和矩形必须来自同一个元素（见 ax::ax_selection 的注释），
            // 否则会出现「译文对、图标飘到别处」——云之家这类 AX 树很薄的应用上实测过
            // 取词锚点：优先「刚按下的点」（选区就在那儿），否则用当前指针位置
            let probe_point = last_press.filter(|(at, _)| at.elapsed() < Duration::from_secs(2)).map(|(_, p)| p).or_else(|| {
                if gesture {
                    Some(mouse::position_topleft())
                } else {
                    None
                }
            });
            // ---- 方案 A：剪贴板监听 ----
            // 用户自己按 ⌘C（或右键复制）时，直接拿剪贴板内容弹按钮。
            // 不合成输入、不依赖 AX，任何应用都成立。
            // Bind every AX route to the current foreground app, never LAST_APP_PID.
            let Some(owner) = appcopy::frontmost_pid().filter(|pid| *pid != std::process::id() as i32) else {
                continue;
            };
            let context = (owner, unsafe { ax::focused_window_key(owner) });
            if observed_owner != Some(context) {
                observed_owner = Some(context);
                observed_bundle = appcopy::bundle_id_for_pid(owner);
                app_copy_gate = AppCopyGate::default();
                clip_selection = None;
            }
            let gesture = mac_selection::gesture_for_point(gesture,
                if gesture { probe_point.and_then(|point| unsafe { ax::point_owner_pid(point) }) } else { None }, owner);
            if !gesture { pending_selection_check = None; }
            // File browsers can copy even a single selected icon as plain text.
            // Never probe their trees, press Copy, or reuse a clipboard selection.
            let (mut sel, allow_copy) = match observed_bundle.as_str() {
                "com.apple.finder" => (unsafe { ax::finder_editor_selection(owner) }, false),
                "com.apple.dock" => (None, false),
                _ => (unsafe { ax::ax_selection_for_pid(gesture, probe_point, Some(owner)) }, true),
            };
            if !allow_copy {
                clip_selection = None;
                if let Some(at) = pending_selection_check.take() { handled_release = Some(at); }
            }
            if appcopy::frontmost_pid() != Some(owner) { continue; }
            if unsafe { ax::focused_window_key(owner) } != context.1 { continue; }
            let allowed = gate.allows(context, press_seq, gesture, sel.as_ref().map(|s| s.text.as_str()));
            let gesture = gate.gesture_allowed(context, press_seq, gesture);
            if !gesture { pending_selection_check = None; }
            let prefer_app_copy = mac_selection::requires_app_copy(&observed_bundle);
            let app_copy_attempt = prefer_app_copy && app_copy_gate.should_copy(
                press_seq, !down && (allowed || pending_selection_check.is_some()),
                sel.as_ref().map(|s| s.text.as_str()),
            );
            if down || !allowed { sel = None; }
            // Never let CloudHub's shifted AX text replace the authoritative Copy
            // result on a later poll. A failed Copy must not translate partial text.
            if prefer_app_copy { sel = None; }
            {
                let count = clipboard::change_count();
                if count != last_clip_count {
                    last_clip_count = count;
                    if allow_copy && !clipboard::is_self_inflicted(count) && config::load().copy_to_popup {
                        // AX 已经拿到选区时，这次复制不再弹按钮。
                        // 为什么：这条兜底是为「AX 拿不到选区」的应用（Safari / Muse / Grok Bot）准备的；
                        // 在备忘录、Chrome、终端这些 AX 正常的应用里，选区的图标本来就会出现，
                        // 再因为每一次 ⌘C 弹一次，等于把常复制的人天天骚扰一遍（用户实测反馈）。
                        if sel.is_some() {
                            eprintln!(
                                "[beek] 剪贴板监听：AX 已有选区 → 这次复制不额外弹按钮（避免每次 ⌘C 都弹）"
                            );
                        } else if let Some(text) = clipboard::read_string() {
                            let text = text.trim().to_string();
                            if !text.is_empty() && !is_url(&text) {
                                let (px, py) = mouse::position_topleft();
                                let b = anchor_at(px, py);
                                let rect = icon_rect_for(&b);
                                eprintln!(
                                    "[beek] 剪贴板监听：拿到 {:?}（{} 字符）→ 在鼠标旁弹按钮",
                                    text.chars().take(20).collect::<String>(),
                                    text.chars().count()
                                );
                                clip_selection = Some((text.clone(), b, rect, Instant::now()));
                                sel = Some(ax::Selection {
                                    text,
                                    bounds: b,
                                    source: "clipboard-watch",
                                });
                            }
                        }
                    }
                }
            }
            // 缺失 AX 选区，或应用的 AX 文本已知不可靠时，按新选区读取应用自身拷贝。
            // 每次手势/键盘改选最多一次；云之家不回退到已知错位的 AX 文本。
            if sel.is_none() && (if prefer_app_copy { app_copy_attempt } else { pending_selection_check.is_some() }) {
                if let Some(at) = pending_selection_check { handled_release = Some(at); }
                clip_selection = None;
                let (px, py) = last_press.map(|(_, p)| p).unwrap_or((0., 0.));
                if prefer_app_copy {
                    eprintln!("[beek] 取词：应用 AX 文本不可靠，读取应用自身拷贝结果");
                } else {
                    let who = unsafe { ax::describe_frontmost() };
                    let at = unsafe { ax::describe_at_position(px, py) };
                    eprintln!("[beek] 取词：AX 没有返回选区（{}；{}；鼠标刚在 ({:.0}, {:.0}) 划过）", who, at, px, py);
                }
                // 先走「让应用自己交出来」：AppleScript（浏览器）+ 按它的「拷贝」菜单项。
                // 这是 SelectedTextKit/Easydict 的主路线，比合成按键可靠得多。
                let mut got: Option<String> = None;
                // 应用明确说「没选中」时，就别再去合成 ⌘C 了 —— 那是权威答案
                let mut app_says_no_selection = false;
                if appcopy::frontmost_pid() != Some(owner) || unsafe { ax::focused_window_key(owner) } != context.1 {
                    continue;
                }
                match appcopy::selected_text_via_app(owner, &observed_bundle) {
                    appcopy::Outcome::Copied(t) => got = Some(t),
                    appcopy::Outcome::NoSelection => {
                        app_says_no_selection = true;
                        eprintln!("[beek] 取词：应用说没有可拷贝的内容（没选中），不弹按钮");
                    }
                    appcopy::Outcome::Unavailable => {}
                }
                if mouse_track().lock().unwrap().press_seq != press_seq
                    || appcopy::frontmost_pid() != Some(owner)
                    || unsafe { ax::focused_window_key(owner) } != context.1 {
                    clip_selection = None;
                    continue;
                }
                if let Some(text) = got {
                    let b = anchor_at(px, py);
                    let rect = icon_rect_for(&b);
                    clip_selection = Some((text.clone(), b, rect, Instant::now()));
                    sel = Some(ax::Selection {
                        text,
                        bounds: b,
                        source: "app-copy",
                    });
                } else if !app_says_no_selection && config::load().clipboard_fallback {
                    match clipboard::copy_selection() {
                        Some(text) => {
                            eprintln!(
                                "[beek] 取词：剪贴板兜底拿到 {} 字符",
                                text.chars().count()
                            );
                            let b = anchor_at(px, py);
                            let rect = icon_rect_for(&b);
                            clip_selection =
                                Some((text.clone(), b, rect, Instant::now()));
                            sel = Some(ax::Selection {
                                text,
                                bounds: b,
                                source: "clipboard",
                            });
                        }
                        // 兜底跑了但没拿到内容：留日志，否则分不清是「没触发」还是「复制为空」
                        None => eprintln!(
                            "[beek] 取词：剪贴板兜底也没拿到内容（该应用可能没响应 ⌘C）"
                        ),
                    }
                }
            }
            if appcopy::frontmost_pid() != Some(owner) || unsafe { ax::focused_window_key(owner) } != context.1
                || mouse_track().lock().unwrap().press_seq != press_seq { clip_selection = None; continue; }
            let cur = sel.as_ref().map(|s| s.text.clone()).or_else(|| {
                clip_selection
                    .as_ref()
                    .filter(|(_, _, _, at)| at.elapsed() < Duration::from_secs(8))
                    .map(|(t, _, _, _)| t.clone())
            });
            match cur {
                Some(t) if is_url(&t) => {
                    if icon_shown {
                        let _ = tx.send(UiEvent::HideIcon);
                        icon_shown = false;
                    }
                    last.clear();
                    stable_since = None;
                }
                Some(t) => {
                    if t != last {
                        if debug {
                            eprintln!("[beek] 新选区: {:?}", t);
                        }
                        last = t;
                        stable_since = Some(Instant::now());
                        if icon_shown {
                            let _ = tx.send(UiEvent::HideIcon);
                            icon_shown = false;
                        }
                    } else if let Some(since) = stable_since {
                        if !icon_shown && since.elapsed() >= Duration::from_millis(300) {
                            // 位置来源：AX 当刻给的就用它；否则用记住的剪贴板选区。
                            // （剪贴板监听只在自己那一 tick 里设置 sel，之后 AX 依然读不到，
                            //   只看 sel 会导致「粘住」的选区永远弹不出按钮 —— 实测踩过）
                            let pos = match sel.as_ref() {
                                Some(s) => Some((s.bounds, s.source, false)),
                                None => clip_selection
                                    .as_ref()
                                    .map(|(_, b, _, _)| (*b, "clipboard-watch", true)),
                            };
                            if let Some((bounds, source, preset)) = pos {
                                let (b, anchor) = if preset {
                                    // clip_selection 里存的就是算好的锚点，直接用
                                    (bounds, "clipboard-watch")
                                } else {
                                    if gesture {
                                        anchor_for(&bounds, source, last_press, mouse::position_topleft())
                                    } else {
                                        // Keyboard selections must not borrow an unrelated mouse click.
                                        (bounds, "ax-keyboard")
                                    }
                                };
                                eprintln!(
                                    "[beek] 选区矩形（来源={}，锚点={}）：x={:.0} y={:.0} w={:.0} h={:.0}",
                                    source, anchor, b.x, b.y, b.w, b.h
                                );
                                icon_rect = Some(icon_rect_for(&b));
                                let _ = tx.send(UiEvent::ShowIcon(b, last.clone(), press_seq));
                                icon_shown = true;
                                stable_since = None;
                            }
                        }
                    }
                }
                None => {
                    if icon_shown {
                        let _ = tx.send(UiEvent::HideIcon);
                        icon_shown = false;
                    }
                    last.clear();
                    stable_since = None;
                }
            }
        }
    });
}

// ---------- 命令行自检（BEEK_TRANSLATE_SELFTEST=1）----------
/// 不需要辅助功能权限、不需要图形界面，直接量接口耗时。
/// 用来验证「关思维链 + 流式」到底把等待时间压到了多少。
fn translate_selftest() {
    anchor_selftest();
    if std::env::var("BEEK_CLIP_SELFTEST").is_ok() {
        clipboard::selftest();
    }
    const SAMPLE: &str = "The quick brown fox jumps over the lazy dog. This sentence is long enough to show how fast the first characters arrive.";
    eprintln!("[自检] 文本 {} 字符", SAMPLE.chars().count());

    let t0 = Instant::now();
    match translate::translate(SAMPLE) {
        Ok(s) => eprintln!("[自检] 非流式：总计 {}ms → {}", ms(t0), s),
        Err(e) => eprintln!("[自检] 非流式失败：{}", e),
    }

    let t1 = Instant::now();
    let mut first: Option<u128> = None;
    let result = translate::translate_stream(SAMPLE, |chunk| {
        if first.is_none() {
            first = Some(ms(t1));
            eprintln!("[自检] 流式首字 {}ms：{:?}", ms(t1), chunk);
        }
    });
    eprintln!(
        "[自检] 流式：首字 {}ms，总计 {}ms → {}",
        match first {
            Some(v) => format!("{}", v),
            None => "无内容".to_string(),
        },
        ms(t1),
        match result {
            Ok(s) => s,
            Err(e) => format!("失败：{}", e),
        }
    );

    // ---- 单词模式：词典式详解（含读音）----
    eprintln!(
        "[自检] 单词判定：\"serendipity\"={}（期望 true）  \"hello world\"={}（期望 false）  \"智能体\"={}（期望 true）  超长词={}（期望 false）",
        translate::is_single_word("serendipity"),
        translate::is_single_word("hello world"),
        translate::is_single_word("智能体"),
        translate::is_single_word(&"a".repeat(40))
    );
    let (p1, b1) = translate::split_pron("读音：/ˌserənˈdɪpəti/\n- n. 意外发现珍宝的运气");
    eprintln!(
        "[自检] 读音拆分：读音={:?}（期望 Some(/ˌserənˈdɪpəti/)）正文={:?}",
        p1, b1
    );
    let (p2, _) = translate::split_pron("读音：/ˌserə");
    eprintln!("[自检] 读音未收完（还没有换行）不拆：{:?}（期望 None）", p2);
    let (p3, _) = translate::split_pron("这是一段译文，没有读音行");
    eprintln!("[自检] 没有读音行时不动正文：{:?}（期望 None）", p3);

    const WORD: &str = "serendipity";
    let t2 = Instant::now();
    match translate::explain(WORD) {
        Ok(s) => {
            let (pron, body) = translate::split_pron(&s);
            eprintln!(
                "[自检] 单词详解：总计 {}ms，读音={:?}，正文 {} 字",
                ms(t2),
                pron,
                body.chars().count()
            );
            eprintln!("[自检] 单词详解正文预览：\n{}", body);
        }
        Err(e) => eprintln!("[自检] 单词详解失败：{}", e),
    }

    let t3 = Instant::now();
    let mut first_word_chunk: Option<u128> = None;
    let streamed = translate::explain_stream(WORD, |chunk| {
        if first_word_chunk.is_none() {
            first_word_chunk = Some(ms(t3));
            eprintln!("[自检] 详解流式首字 {}ms：{:?}", ms(t3), chunk);
        }
    });
    eprintln!(
        "[自检] 详解流式：首字 {}ms，总计 {}ms，结果 {}",
        match first_word_chunk {
            Some(v) => format!("{}", v),
            None => "无内容".to_string(),
        },
        ms(t3),
        match streamed {
            Ok(s) => format!("{} 字", s.chars().count()),
            Err(e) => format!("失败：{}", e),
        }
    );
}

// ---------- 自检（BEEK_SELFTEST=1）----------
/// 无需辅助功能权限，直接注入模拟选区走完整链路，
/// 用于验证「蜜蜂图标窗口 → 翻译请求 → 结果弹窗」这条链路真的能跑通。
fn spawn_selftest(tx: mpsc::Sender<UiEvent>, orig_show_in_dock: bool) {
    std::thread::spawn(move || {
        const SAMPLE: &str = "The quick brown fox jumps over the lazy dog.";
        // 回归用例用：足够长，保证「关闭弹窗」发生在结果返回之前
        const LONG_SAMPLE: &str =
            "Selection translation tools usually live in the menu bar and wait for the user \
             to highlight a piece of text. The hard part is not the translation itself, but \
             making the interface feel instant: the icon has to appear next to the selection \
             within a few hundred milliseconds, and the result window must open right away \
             instead of blocking on the network request. When the request is still in flight \
             and the user dismisses the window, a late response must never bring the window \
             back, otherwise the whole tool feels haunted by ghosts of previous requests.";
        let b = SelBounds { x: 600.0, y: 400.0, w: 220.0, h: 20.0 };
        std::thread::sleep(Duration::from_secs(2));
        eprintln!("[自检] 注入模拟选区（屏幕坐标 600,400 220x20）→ 显示蜜蜂图标");
        let _ = tx.send(UiEvent::ShowIcon(b, SAMPLE.to_string(), 0));

        std::thread::sleep(Duration::from_secs(2));
        eprintln!("[自检] 模拟点击蜜蜂图标 → 发起翻译（弹窗应立即出现，内容流式填充）");
        let _ = tx.send(UiEvent::StartTranslate(SAMPLE.to_string(), b));

        std::thread::sleep(Duration::from_secs(1));
        eprintln!(
            "[自检] 点击后 1 秒：可见翻译弹窗 {} 个（期望 1，说明弹窗不依赖翻译完成）",
            menubar::popup_window_count()
        );
        menubar::dump_windows("自检：点击图标 1 秒后");

        // 回归用例：翻译「还在请求中」就关掉弹窗，迟到的结果不能把弹窗再弹回来。
        // 用长文本，并等上一条翻译彻底结束，保证关闭动作确实发生在收到结果之前。
        std::thread::sleep(Duration::from_secs(5));
        eprintln!("[自检] 回归：再次发起翻译（长文本），400ms 后关闭弹窗");
        let _ = tx.send(UiEvent::StartTranslate(LONG_SAMPLE.to_string(), b));
        std::thread::sleep(Duration::from_millis(400));
        eprintln!("[自检] 模拟点击弹窗关闭（此时请求仍在飞行中）");
        let _ = tx.send(UiEvent::ClosePopup);

        std::thread::sleep(Duration::from_secs(10));
        eprintln!(
            "[自检] 关闭后 10 秒：可见翻译弹窗 {} 个（期望 0，迟到的结果不得重新弹窗）",
            menubar::popup_window_count()
        );
        menubar::dump_windows("自检：请求途中关闭弹窗 10 秒后");
        menubar::dump_menu();
        // 版本比较是纯函数，顺带断言一遍（更新功能最容易错的就是这里）
        update::selftest();

        // ---- 菜单功能：设置 API Key → 检查更新 → 关于 ----
        // 配置写入这块会动真实 config.json，所以先快照、跑完恢复
        // （不用假 HOME：换掉 HOME 会让 AppKit 在某些阶段抛异常，自检跑不完）
        let cfg_path = config::config_path();
        let cfg_backup = std::fs::read(&cfg_path).ok();
        eprintln!(
            "[自检] 菜单功能：触发「设置 API Key…」（原配置已快照：{} 字节）",
            cfg_backup.as_ref().map(|b| b.len()).unwrap_or(0)
        );
        let _ = tx.send(UiEvent::OpenKeySettings);
        std::thread::sleep(Duration::from_millis(400));
        let saved = config::load().provider(config::ARK);
        eprintln!(
            "[自检] 配置回读：api_key 长度={}（期望 21）model={:?}（期望 selftest-model）配置路径={}",
            saved.api_key.chars().count(),
            saved.model,
            config::config_path().display()
        );

        eprintln!("[自检] 菜单功能：触发「检查更新…」（会真的请求 GitHub API）");
        let _ = tx.send(UiEvent::CheckUpdate);
        std::thread::sleep(Duration::from_secs(6));

        eprintln!("[自检] 菜单功能：触发「关于 BeeK」（自检模式走「检查更新」分支）");
        let _ = tx.send(UiEvent::OpenAbout);
        std::thread::sleep(Duration::from_secs(6));
        update::selftest_install();
        if let Ok(url) = std::env::var("BEEK_UPDATE_SELFTEST_URL") {
            update::selftest_download(&url);
        }
        // 恢复用户原配置（快照是什么就写回什么）
        match &cfg_backup {
            Some(bytes) => match std::fs::write(&cfg_path, bytes) {
                Ok(_) => eprintln!(
                    "[自检] 已恢复原配置（{} 字节）→ {}",
                    bytes.len(),
                    cfg_path.display()
                ),
                Err(e) => eprintln!("[自检] ⚠️ 恢复配置失败：{}", e),
            },
            None => {
                let _ = std::fs::remove_file(&cfg_path);
                eprintln!("[自检] 原本没有配置文件，已删除自检写入的 config.json");
            }
        }
        eprintln!("[自检] 菜单功能验证结束");

        // ---- 定位回归：弹窗不得盖住选区 ----
        // 用 dh=982 的屏幕算纯函数，覆盖「下方放得下 / 放不下要转上方」两种情形
        // （选区坐标是屏幕左上原点：500 = 屏幕中上部，900 = 贴近屏幕底边）
        for &(label, sel_y) in &[("屏幕中部", 500.0f64), ("屏幕下部", 900.0f64)] {
            let bb = SelBounds { x: 600.0, y: sel_y, w: 220.0, h: 20.0 };
            let (sx, sy, sw, sh) = gpui_rect(bb, 982.0);
            let (px_, py_, side, max_h, anchor) =
                popup_placement(1512.0, 982.0, sx, sy, sh, 200.);
            // 按最坏情况（卡片长到高度上限）检查是否压住选区
            let card_h = max_h;
            let card_top = if anchor { py_ + max_h - card_h } else { py_ };
            let hit = overlaps(sx, sy, sw, sh, px_, card_top, POPUP_W, card_h);
            eprintln!(
                "[自检] 定位({}): 选区 top={:.0} 高={:.0} → 弹窗 ({:.0}, {:.0}) {}，上限 {:.0}，锚底={}，压住选区={}（期望 false）",
                label, sy, sh, px_, py_, side, max_h, anchor, hit
            );
        }
        // 真实窗口：注入一个贴近屏幕底部的选区，看弹窗是否转到选区上方
        let bot = SelBounds { x: 600.0, y: 900.0, w: 220.0, h: 20.0 };
        eprintln!("[自检] 几何回归：注入贴近屏幕底部的选区（屏幕坐标 600,900 220x20）");
        let _ = tx.send(UiEvent::ShowIcon(bot, SAMPLE.to_string(), mouse_track().lock().unwrap().press_seq + 1));
        std::thread::sleep(Duration::from_millis(400));
        let _ = tx.send(UiEvent::StartTranslate(SAMPLE.to_string(), bot));
        std::thread::sleep(Duration::from_secs(1));
        menubar::dump_windows("自检：底部选区弹出时");
        let _ = tx.send(UiEvent::ClosePopup);
        std::thread::sleep(Duration::from_millis(300));

        // ---- 高度随内容增长 + 复制 ----
        // 用长文本：流式过程中应看到弹窗高度一段段变大，最后触发复制供外部校验
        let _ = tx.send(UiEvent::ShowIcon(b, LONG_SAMPLE.to_string(), mouse_track().lock().unwrap().press_seq + 1));
        std::thread::sleep(Duration::from_millis(300));
        let _ = tx.send(UiEvent::StartTranslate(LONG_SAMPLE.to_string(), b));
        std::thread::sleep(Duration::from_secs(4));
        menubar::dump_windows("自检：长文本流式结束后");
        // ---- 真实拖动：把弹窗挪到别处（用户拖拖动条时每 16ms 走的就是这个函数）----
        // 注意：AppKit 的窗口事务只能在主线程做，所以这里把动作发给主循环执行
        eprintln!("[自检] 真实拖动：请求主线程把弹窗左上角移到 Cocoa (520, 700)");
        let _ = tx.send(UiEvent::DragTest(520.0, 700.0));
        std::thread::sleep(Duration::from_millis(300));
        eprintln!("[自检] 触发复制（与点弹窗里的「复制」按钮同一条路径）");
        let _ = tx.send(UiEvent::CopyResult);
        std::thread::sleep(Duration::from_millis(600));
        let _ = tx.send(UiEvent::ClosePopup);
        std::thread::sleep(Duration::from_millis(300));

        // ---- 「点击弹窗外部关闭」判定（纯函数）----
        let r = (500.0f64, 300.0f64, 380.0f64, 320.0f64);
        eprintln!(
            "[自检] 外部点击判定：弹窗内新按下={}（期望 false）  弹窗内持续按住={}（期望 false）",
            should_close_on_press(0, 1, 600.0, 400.0, r),
            should_close_on_press(1, 1, 600.0, 400.0, r)
        );
        eprintln!(
            "[自检] 外部点击判定：弹窗外新按下={}（期望 true）   弹窗外持续按住={}（期望 false）",
            should_close_on_press(0, 1, 100.0, 100.0, r),
            should_close_on_press(1, 1, 100.0, 100.0, r)
        );
        eprintln!(
            "[自检] 外部点击判定：无按键={}（期望 false）        弹窗边界上(500,300)={}（期望 false）",
            should_close_on_press(0, 0, 100.0, 100.0, r),
            should_close_on_press(0, 1, 500.0, 300.0, r)
        );

        // ---- 拖动条（≡）判定（纯函数）----
        let g = PopupGeom {
            x: 600.,
            y: 590.,
            max_h: 320.,
            anchor_bottom: false,
            dh: 982.,
            card_h: 268.,
            side: "下方",
        };
        let h = drag_handle_cocoa(&g);
        let strip_h = (POPUP_PAD + POPUP_DRAG_H) as f64;
        eprintln!(
            "[自检] 拖动条区域(Cocoa)：({:.0}, {:.0}) {:.0}x{:.0}（期望上沿={:.0}、高={:.0}，卡片下沿={:.0}）",
            h.0, h.1, h.2, h.3, 982.0 - 590.0, strip_h, 982.0 - (590.0 + 268.0)
        );
        let (mx_, my_) = (h.0 + h.2 / 2.0, h.1 + h.3 / 2.0);
        eprintln!(
            "[自检] 拖动判定：条内新按下={}（期望 true）  条内持续按住={}（期望 false）",
            drag_starts(0, 1, mx_, my_, h),
            drag_starts(1, 1, mx_, my_, h)
        );
        eprintln!(
            "[自检] 拖动判定：条下方正文处按下={}（期望 false，不得靠拖正文移动窗口）  条上方按下={}（期望 false）",
            drag_starts(0, 1, mx_, h.1 - 5.0, h),
            drag_starts(0, 1, mx_, h.1 + h.3 + 5.0, h)
        );

        // ---- 单词模式：单个词应该出「词 + 读音 + 发音图标」标题行 ----
        let wb = SelBounds { x: 600.0, y: 240.0, w: 90.0, h: 20.0 };
        eprintln!("[自检] 单词模式：注入单个词（serendipity），期望弹窗顶部有「词 + 读音 + 线描发音图标」");
        let _ = tx.send(UiEvent::StartTranslate("serendipity".to_string(), wb));
        std::thread::sleep(Duration::from_secs(8));
        menubar::dump_windows("自检：单词模式弹窗（应比整句译文多一行标题）");
        eprintln!(
            "[自检] 单词模式判定：serendipity={}（期望 true）  hello world={}（期望 false）",
            translate::is_single_word("serendipity"),
            translate::is_single_word("hello world")
        );
        let (pron_demo, body_demo) = translate::split_pron("读音：/ˌserənˈdɪpəti/\n- n. 意外发现珍宝的运气");
        eprintln!(
            "[自检] 读音拆分：读音={:?} 正文={:?}",
            pron_demo, body_demo
        );
        let (not_done, _) = translate::split_pron("读音：/ˌserə");
        eprintln!("[自检] 读音行没收完（无换行）时不拆：{:?}（期望 None）", not_done);
        let _ = tx.send(UiEvent::ClosePopup);
        std::thread::sleep(Duration::from_millis(300));

        eprintln!(
            "[自检] 点击菜单项前：activationPolicy={} 勾选={}",
            menubar::activation_policy(),
            menubar::toggle_item_state()
        );
        let p1 = menubar::trigger_dock_toggle();
        eprintln!(
            "[自检] 第一次点击「在 Dock 中显示」后：activationPolicy={}（0=显示 1=隐藏）勾选={}",
            p1,
            menubar::toggle_item_state()
        );
        std::thread::sleep(Duration::from_secs(1));
        let p2 = menubar::trigger_dock_toggle();
        eprintln!(
            "[自检] 第二次点击「在 Dock 中显示」后：activationPolicy={}（0=显示 1=隐藏）勾选={}",
            p2,
            menubar::toggle_item_state()
        );

        // 恢复用户原本的设置（自检不应该改动用户配置）
        if config::load().show_in_dock != orig_show_in_dock {
            config::update(|c| c.show_in_dock = orig_show_in_dock);
            menubar::set_dock_visible(orig_show_in_dock);
        }
        eprintln!("[自检] 完成，show_in_dock 已恢复为 {}", orig_show_in_dock);
    });
}

const POPUP_CACHE_SAMPLE: &str = "The quick brown fox jumps over the lazy dog.";

/// No config or clipboard writes. One synthetic translation, then a cached replay.
/// The smoke process exits after completion or a 65-second request deadline.
fn spawn_popup_cache_selftest(tx: mpsc::Sender<UiEvent>) {
    std::thread::spawn(move || {
        let b = SelBounds { x: 600., y: 400., w: 220., h: 20. };
        let press = mouse_track().lock().unwrap().press_seq;
        let _ = tx.send(UiEvent::StartTranslate(POPUP_CACHE_SAMPLE.into(), b));
        std::thread::sleep(Duration::from_millis(200));
        let _ = tx.send(UiEvent::ShowIcon(b, POPUP_CACHE_SAMPLE.into(), press));
        std::thread::sleep(Duration::from_secs(1));
        let _ = tx.send(UiEvent::PopupCacheProbe { windows: 1, cached: false, finish: false });
        let deadline = Instant::now() + Duration::from_secs(65);
        while Instant::now() < deadline {
            if translate::TranslationRequest::prepare(POPUP_CACHE_SAMPLE, false)
                .ok().and_then(|r| r.cached()).is_some() {
                // Allow the completion event to reach the UI before replaying.
                std::thread::sleep(Duration::from_millis(100));
                // AX may report different text after the original selection settles.
                // Discovery alone must not dismiss the completed translation.
                let _ = tx.send(UiEvent::ShowIcon(b, "Another public selection.".into(), press));
                std::thread::sleep(Duration::from_secs(2));
                let _ = tx.send(UiEvent::PopupCacheProbe { windows: 1, cached: true, finish: false });
                let _ = tx.send(UiEvent::StartTranslate(POPUP_CACHE_SAMPLE.into(), b));
                std::thread::sleep(Duration::from_millis(300));
                let _ = tx.send(UiEvent::PopupCacheProbe { windows: 1, cached: true, finish: false });
                let _ = tx.send(UiEvent::ClosePopup);
                std::thread::sleep(Duration::from_millis(200));
                let _ = tx.send(UiEvent::PopupCacheProbe { windows: 0, cached: true, finish: true });
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        // Fails the cache assertion on the UI thread; does not leave a test process.
        let _ = tx.send(UiEvent::PopupCacheProbe { windows: 1, cached: true, finish: true });
    });
}

// ---------- 应用级菜单（主菜单 / Dock 右键菜单）----------
//
// 为什么用 gpui 的菜单 API 而不是自己建 NSMenu：macOS 上 Dock 右键菜单是靠
// `applicationDockMenu:` 这个**委托方法**要的，而 delegate 是 gpui 自己实现的
// （见 gpui platform/mac/platform.rs），手写挂在 NSApp.dockMenu 上的那份会被挡住。
// 主菜单同理：手搓的 NSMenuItem 父项标题会漏成类名（菜单栏上显示「NSMenuItem」）。
//
// 唯一例外是「编辑」菜单：gpui 的 delegate 自己实现了 copy:/paste:，用 gpui 的
// os_action 建出来的项点下去是发给 delegate 再派发成 gpui action，**到不了文本框**，
// 那样「设置 API Key」的输入框按 ⌘V 就没反应。所以那一份仍然手搓并挂到主菜单上
// （见 menubar::install_edit_menu）。
actions!(
    beek_menu,
    [
        CopyPopupSelection,
        SelectPopupBody,
        MenuOpenAbout,
        MenuScreenshotTranslate,
        MenuOnboarding,
        MenuCheckUpdate,
        MenuCacheSettings,
        MenuTranslationSettings,
        MenuReadmeKey,
        MenuAccessibility,
        MenuRestart,
        MenuQuit
    ]
);

fn bind_popup_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-c", CopyPopupSelection, Some("BeeKResult")),
        KeyBinding::new("cmd-a", SelectPopupBody, Some("BeeKResult")),
    ]);
}

fn setup_app_menus(cx: &mut App, tx: mpsc::Sender<UiEvent>, screenshot_shortcut: Option<&str>) {
    // ⌘Q：菜单项上的快捷键来自键位绑定（gpui 的菜单没有 keyEquivalent 字段）
    cx.bind_keys([KeyBinding::new("cmd-q", MenuQuit, None)]);
    bind_popup_keys(cx);

    let intro_tx=tx.clone();
    let screenshot_tx=tx.clone();
    cx.on_action(move |_: &MenuScreenshotTranslate,_cx| {let _=screenshot_tx.send(UiEvent::ScreenshotTranslate);});
    cx.on_action(move |_: &MenuOnboarding,_cx| {let _=intro_tx.send(UiEvent::OpenOnboarding);});
    let t1 = tx.clone();
    cx.on_action(move |_: &MenuOpenAbout, _cx| {
        let _ = t1.send(UiEvent::OpenAbout);
    });
    let t2 = tx.clone();
    cx.on_action(move |_: &MenuCheckUpdate, _cx| {
        let _ = t2.send(UiEvent::CheckUpdate);
    });
    let cache_tx = tx.clone();
    cx.on_action(move |_: &MenuCacheSettings, _cx| {
        let _ = cache_tx.send(UiEvent::OpenCacheSettings);
    });
    let engine_tx = tx.clone();
    cx.on_action(move |_: &MenuTranslationSettings, _cx| {
        let _ = engine_tx.send(UiEvent::OpenTranslationSettings);
    });
    cx.on_action(|_: &MenuReadmeKey, _cx| menubar::open_readme_key_url());
    cx.on_action(|_: &MenuAccessibility, _cx| menubar::open_accessibility_panel());
    cx.on_action(|_: &MenuRestart, _cx| menubar::restart_now());
    cx.on_action(|_: &MenuQuit, _cx| menubar::quit_async());

    refresh_app_menus(cx, screenshot_shortcut);
}

fn refresh_app_menus(cx: &mut App, screenshot_shortcut: Option<&str>) {
    let screenshot_title = menubar::screenshot_title(screenshot_shortcut);
    // 主菜单：第一项就是 macOS 的「app 菜单」（标题用 app 名）
    cx.set_menus(vec![Menu {
        name: "BeeK".into(),
        items: vec![
            MenuItem::action(screenshot_title.clone(), MenuScreenshotTranslate),
            MenuItem::action(localization::tr("使用引导…"), MenuOnboarding),
            MenuItem::action(localization::tr("关于 BeeK"), MenuOpenAbout),
            MenuItem::action(localization::tr("检查更新…"), MenuCheckUpdate),
            MenuItem::action(localization::tr("翻译服务设置…"), MenuTranslationSettings),
            MenuItem::action(localization::tr("翻译缓存设置…"), MenuCacheSettings),
            MenuItem::action(localization::tr("如何获取 API Key…"), MenuReadmeKey),
            MenuItem::separator(),
            MenuItem::action(localization::tr("重新启动 BeeK"), MenuRestart),
            MenuItem::action(localization::tr("退出 BeeK"), MenuQuit),
        ],
    }]);

    // Dock 右键菜单：走 gpui 的 set_dock_menu，AppKit 会经 delegate 拿到它
    cx.set_dock_menu(vec![
        MenuItem::action(screenshot_title, MenuScreenshotTranslate),
        MenuItem::action(localization::tr("使用引导…"), MenuOnboarding),
        MenuItem::action(localization::tr("翻译服务设置…"), MenuTranslationSettings),
        MenuItem::action(localization::tr("翻译缓存设置…"), MenuCacheSettings),
        MenuItem::action(localization::tr("如何获取 API Key…"), MenuReadmeKey),
        MenuItem::separator(),
        MenuItem::action(localization::tr("开启取词权限（辅助功能）…"), MenuAccessibility),
        MenuItem::separator(),
        MenuItem::action(localization::tr("检查更新…"), MenuCheckUpdate),
        MenuItem::action(localization::tr("关于 BeeK"), MenuOpenAbout),
        MenuItem::separator(),
        MenuItem::action(localization::tr("重新启动 BeeK"), MenuRestart),
        MenuItem::action(localization::tr("退出 BeeK"), MenuQuit),
    ]);
}

/// Bounded native placement check, without AX, network or preference writes.
fn display_selftest() {
    Application::new().run(|app| {
        app.spawn(async move |cx| {
            let (tx,_rx)=mpsc::channel();
            let screens=macos_display::screens();
            assert!(!screens.is_empty());
            for screen in &screens {
                for (x,y) in [(screen.bounds.x+100.,screen.bounds.y+100.),
                    (screen.bounds.x+screen.bounds.w-10.,screen.bounds.y+screen.bounds.h-30.)] {
                    let anchor=SelBounds{x,y,w:20.,h:18.};
                    let expected=icon_rect_for(&anchor);
                    let mut icon=open_icon_window(cx,anchor,"Public fixture".into(),0,tx.clone());
                    let actual=icon.as_ref().unwrap().update(cx,|_,w,_|macos_display::window_rect(w).unwrap()).unwrap();
                    assert!((actual.x-expected.x).abs()<1. && actual.y<=expected.y+1.,"icon frame mismatch: {actual:?}");
                    let protected=visible_icon_rect().unwrap();
                    assert!((protected.x-actual.x).abs()<1. && (protected.y-actual.y).abs()<1.);
                    close_icon_window(cx,&mut icon);
                    let (popup,g)=open_popup_window(cx,PopupContent::Result("公开测试译文。".repeat(12)),anchor,None).unwrap();
                    let g=sync_popup_geometry(cx,&popup,g);
                    let actual=popup.update(cx,|_,w,_|macos_display::window_rect(w).unwrap()).unwrap();
                    assert!((actual.x-g.x as f64).abs()<1. && (actual.y-g.y as f64).abs()<1.,"popup frame mismatch: {actual:?}");
                    assert!(actual.x>=screen.bounds.x && actual.x+actual.w<=screen.bounds.x+screen.bounds.w+1.);
                    assert!(actual.y>=screen.bounds.y && actual.y+actual.h<=screen.bounds.y+screen.bounds.h+1.);
                    let mut slot=Some(popup);close_window(cx,&mut slot);
                }
            }
            // Exercise the real native close path and main-loop expiration policy.
            // No AX monitor, HTTP request or preference write is started here.
            let screen=&screens[0];
            let anchor=SelBounds{x:screen.bounds.x+100.,y:screen.bounds.y+100.,w:20.,h:18.};
            let mut gate=PresentationGate::default();
            let timeout=Duration::from_millis(beek::core::policy::SELECTION_BUTTON_TIMEOUT_MS);
            let mut icon=open_icon_window(cx,anchor,"Public idle selection".into(),1,tx.clone());
            icon.as_ref().unwrap().update(cx,|v,_,_|v.shown_at=Instant::now()-timeout).unwrap();
            close_icon_window(cx,&mut icon);
            icon=open_icon_window(cx,anchor,"Public idle selection".into(),2,tx.clone());
            expire_icon_window(cx,&mut icon,&mut gate);
            assert!(icon.is_some(),"a replacement button must get its own deadline");
            icon.as_ref().unwrap().update(cx,|v,_,_|{v.loading=true;v.shown_at=Instant::now()-timeout;}).unwrap();
            expire_icon_window(cx,&mut icon,&mut gate);
            assert!(icon.is_some(),"expiration must not interrupt a consumed click");
            let (popup,_)=open_popup_window(cx,PopupContent::Result("公开测试译文。".into()),anchor,None).unwrap();
            let started=Instant::now();
            icon.as_ref().unwrap().update(cx,|v,_,_|{v.loading=false;v.shown_at=started;}).unwrap();
            while icon.is_some() && started.elapsed()<timeout+Duration::from_secs(2) {
                expire_icon_window(cx,&mut icon,&mut gate);
                cx.background_executor().timer(Duration::from_millis(16)).await;
            }
            assert!(icon.is_none(),"idle button did not close");
            assert!(started.elapsed()>=timeout,"idle button closed before its deadline");
            assert!(visible_icon_rect().is_none(),"closed button retained its native hit target");
            assert!(!gate.accepts(2,"Public idle selection"));
            assert!(gate.accepts(3,"Public idle selection"));
            popup.update(cx,|_,_,_|()).expect("button timeout closed the translation card");
            let mut popup=Some(popup);close_window(cx,&mut popup);
            eprintln!("[beek-icon-timeout-test] PASS idle_closed=true replacement_deadline=true clicked_preserved=true popup_preserved=true");
            eprintln!("[beek-display-test] PASS screens={} anchors={} native_icon_and_popup=true",screens.len(),screens.len()*2);
            let _=cx.update(|app|app.quit());
        }).detach();
    });
}

// Bounded synthetic check of the real PopupView clipboard entry. No selection,
// settings, HTTP, hooks or long-lived polling are started.
#[cfg(feature = "test-fixtures")]
fn copy_result_selftest() {
    struct Restore { snapshot: Option<clipboard::Snapshot>, owned_count: i64 }
    impl Drop for Restore {
        fn drop(&mut self) {
            if clipboard::change_count() == self.owned_count {
                if let Some(snapshot) = &self.snapshot { clipboard::restore(snapshot); clipboard::note_own_write(); }
            }
        }
    }
    Application::new().run(|cx| {
        let _pool = macos_runtime::AutoreleasePool::new();
        let mut restore = Restore { snapshot: clipboard::snapshot(), owned_count: clipboard::change_count() };
        let popup = cx.new(|_| PopupView::new(PopupContent::Loading, Some("word".into()), false, 320.));
        let mut passed = 0;
        for content in [PopupContent::Loading, PopupContent::Error("synthetic failure".into()), PopupContent::Result(String::new()), PopupContent::Result(" \n\t\u{3000}".into())] {
            clipboard::write_string("BeeK public clipboard sentinel");
            restore.owned_count = clipboard::change_count();
            let own_before = clipboard::is_self_inflicted(restore.owned_count);
            let copied = popup.update(cx, |view, cx| { view.content = content; view.copied = false; view.copy(cx) });
            assert!(!copied);
            assert!(!popup.read(cx).copied);
            assert_eq!(clipboard::change_count(), restore.owned_count);
            assert_eq!(clipboard::is_self_inflicted(restore.owned_count), own_before);
            assert_eq!(clipboard::read_string().as_deref(), Some("BeeK public clipboard sentinel"));
            passed += 1;
        }
        for (word, raw, expected) in [
            (None, "读音：ordinary text\n译文", "读音：ordinary text\n译文"),
            (Some("word"), "读音：/wɜ", "word\n读音：/wɜ"),
            (Some("word"), "- n. 单词", "word\n- n. 单词"),
            (Some("word"), "读音：/wɜːd/\n- n. 单词", "word  /wɜːd/\n- n. 单词"),
            (Some("word"), "读音：/wɜːd/\n", "word  /wɜːd/\n"),
        ] {
            let copied = popup.update(cx, |view, cx| { view.word = word.map(str::to_owned); view.content = PopupContent::Result(raw.into()); view.copy(cx) });
            restore.owned_count = clipboard::change_count();
            assert!(copied && popup.read(cx).copied);
            assert_eq!(clipboard::read_string().as_deref(), Some(expected));
            assert!(clipboard::is_self_inflicted(restore.owned_count));
            passed += 1;
        }
        eprintln!("[beek-copy-result-test] PASS cases={} actual_clipboard=true no_http=true", passed);
        drop(restore);
        cx.quit();
    });
}

#[cfg(feature = "test-fixtures")]
#[path = "../tests/macos/popup_interaction.rs"]
mod popup_interaction;

// ---------- 主入口 ----------
fn main() {
    if beek::capture::worker_main() {return;}
    #[cfg(feature = "test-fixtures")]
    if std::env::var_os("BEEK_CAPTURE_LAYOUT_SELFTEST").is_some() {
        beek::capture::ui::layout_selftest();
        return;
    }
    #[cfg(feature = "test-fixtures")]
    if std::env::var_os("BEEK_POPUP_INTERACTION_SELFTEST").is_some() { popup_interaction::run(); return; }
    #[cfg(feature = "test-fixtures")]
    if std::env::var_os("BEEK_COPY_RESULT_SELFTEST").is_some() { copy_result_selftest(); return; }
    if std::env::var("BEEK_DISPLAY_SELFTEST").is_ok() { display_selftest(); return; }
    if std::env::var("BEEK_TRANSLATE_SELFTEST").is_ok() {
        translate_selftest();
        return;
    }
    if std::env::var("BEEK_AX_PROBE").is_ok() {
        // 诊断模式：把一个应用的 AX 选区情况打出来，不开窗口
        unsafe { ax::ax_probe() };
        return;
    }
    if std::env::var("BEEK_AX_WATCH").is_ok() {
        // 监听模式：装全局事件 tap（照豆包的做法用 CGEventTap），
        // 在用户划词的**那一刻**报告 AX 现场 —— 这样采集到的证据才是有效的
        // （从终端里跑普通探针时目标应用不是活动应用，它不会报选区）
        unsafe { ax::ax_watch() };
        return;
    }
    if std::env::var("BEEK_UPDATE_CHECK").is_ok() {
        // 只查一次更新并打印结果（不需要点菜单，便于发布后验证）。
        // 再加 BEEK_UPDATE_PREPARE=<zip 地址> 还能把「下载 → 解压」也跑一遍。
        update::check_selftest();
        return;
    }
    if std::env::var("BEEK_UPDATE_APPLY").is_ok() {
        // 全流程：查更新 → 下载 → 解压 → 生成替换脚本 → 启动脚本 → 退出自己。
        // 用来端到端验证「自动更新」这条路（正常用户是点菜单里的「下载并更新」）。
        // 允许用本地/自定义地址替代资产地址：没有外网时也能验证「下载 → 替换」整条链路
        let local = std::env::var("BEEK_UPDATE_SELFTEST_URL").ok();
        let checked = match (update::check(), local.clone()) {
            (Ok(Some(mut rel)), Some(url)) => {
                rel.asset_url = Some(url);
                Ok(Some(rel))
            }
            (other, _) => other,
        };
        match checked {
            Ok(Some(rel))
                if local.is_some() || update::is_newer(&rel.version, update::CURRENT_VERSION) =>
            {
                eprintln!("[自检] 开始下载 {}（资产 {:?}）", rel.tag, rel.asset_url);
                match update::prepare(&rel) {
                    Ok(new_app) => match update::install_script(&new_app, &rel.version) {
                        Ok(script) => {
                            eprintln!("[自检] 替换脚本：{}", script.display());
                            match update::run_script(&script) {
                                Ok(_) => {
                                    eprintln!("[自检] 脚本已启动，本进程退出，等待被替换");
                                    std::process::exit(0);
                                }
                                Err(e) => eprintln!("[自检] 启动替换脚本失败：{}", e),
                            }
                        }
                        Err(e) => eprintln!("[自检] 生成替换脚本失败：{}", e),
                    },
                    Err(e) => eprintln!("[自检] 下载/解压失败：{}", e),
                }
            }
            Ok(Some(rel)) => eprintln!("[自检] 已是最新（远端 {}）", rel.tag),
            Ok(None) => eprintln!("[自检] 远端还没有 release"),
            Err(e) => eprintln!("[自检] 检查更新失败：{}", e),
        }
        return;
    }
    if std::env::var("BEEK_UPDATE_SCRIPT_DUMP").is_ok() {
        // 诊断：把两种安装脚本都生成出来（立即更新 / 静默安装），检查分支对不对
        let fake_dir = std::env::temp_dir().join("beek-script-dump");
        let fake_app = fake_dir.join("BeeK.app");
        let _ = std::fs::create_dir_all(&fake_app);
        for (name, relaunch) in [("update-immediate", true), ("update-silent", false)] {
            match update::install_script_to(&fake_app, "9.9.9", relaunch, name) {
                Ok(p) => eprintln!("[自检] 已生成 {}", p.display()),
                Err(e) => eprintln!("[自检] 生成失败：{}", e),
            }
        }
        let _ = std::fs::remove_dir_all(&fake_dir);
        return;
    }
    if std::env::var("BEEK_QUIT_TEST").is_ok() {
        // 诊断：走一遍真实的菜单退出路径（bootout + 移除 plist + 可能存在的静默安装）
        eprintln!("[自检] 走真实退出路径（等价于点菜单「退出 BeeK」）");
        menubar::quit_now();
    }
    if std::env::var("BEEK_APPCOPY_SELFTEST").is_ok() {
        // 直接验证「让应用自己交选区」这两条路（AppleScript / 菜单拷贝）。
        // 用法：先在目标应用里选好文字、让它保持前台，再跑这个。
        let pid = appcopy::frontmost_pid().unwrap_or(0);
        let bid = appcopy::bundle_id_for_pid(pid);
        let original = clipboard::snapshot();
        eprintln!("[自检] 前台 pid={} bundle={:?}", pid, bid);
        match appcopy::selected_text_via_app(pid, &bid) {
            appcopy::Outcome::Copied(t) => eprintln!(
                "[自检] 拿到文本（{} 字符）→ 通过",
                t.chars().count()
            ),
            appcopy::Outcome::NoSelection => eprintln!("[自检] 应用说没选中（拷贝菜单项是灰的）"),
            appcopy::Outcome::Unavailable => eprintln!("[自检] 两条路都走不通"),
        }
        assert!(original == clipboard::snapshot(), "app Copy did not restore all clipboard types");
        eprintln!("[beek-appcopy-test] PASS clipboard_restored=true own_write={}", clipboard::is_self_inflicted(clipboard::change_count()));
        return;
    }
    if std::env::var("BEEK_CLIP_SELFTEST").is_ok() {
        // 只验证「模拟 ⌘C + 剪贴板」两个原语（先在前台应用里选好一段文字再跑）
        clipboard::selftest();
        return;
    }

    let lock_path = config::config_path().with_file_name("runtime.lock");
    if let Some(dir) = lock_path.parent() {
        if let Err(error) = std::fs::create_dir_all(dir) {
            eprintln!("[beek] 无法创建运行目录：{error}");
            return;
        }
    }
    let _instance = match macos_runtime::lock_instance(&lock_path) {
        Ok(lock) => lock,
        Err(error) => {
            eprintln!("[beek] 无法取得单实例锁（可能已有 BeeK 在运行）：{error}");
            return;
        }
    };
    let app = Application::new();
    // 这个 app 没有任何窗口：点 Dock 图标时 macOS 发的是「重新打开」
    // （applicationShouldHandleReopen）。不处理的话用户看起来就是「点了没反应」。
    // 界面就是菜单栏那个菜单，所以把同一份弹出来。
    app.on_reopen(|_cx: &mut App| {
        // 注意：这个回调是在 gpui 持有整份 App 借用时跑的，所以只能做「立刻返回」的事。
        // 弹菜单是模态循环，必须丢给主队列（见 menubar::popup_status_menu_async 的说明）。
        menubar::popup_status_menu_async();
    });
    app.run(|cx: &mut App| {
        let mut cfg = config::load();
        let update_ui_probe = std::env::var_os("BEEK_UPDATE_UI_SELFTEST").is_some();
        if update_ui_probe && std::env::var("BEEK_UPDATE_UI_LANGUAGE").as_deref() == Ok("en") { cfg.ui_language = config::UiLanguage::English; }
        let diagnostic=["BEEK_SELFTEST","BEEK_POPUP_CACHE_SELFTEST","BEEK_TRANSLATION_SETTINGS_ON_START","BEEK_CACHE_SETTINGS_ON_START","BEEK_ABOUT_ON_START","BEEK_UPDATE_UI_SELFTEST"].iter().any(|k|std::env::var_os(k).is_some());
        let show_onboarding=std::env::var_os("BEEK_ONBOARDING_ON_START").is_some() || onboarding::should_show(cfg.onboarding_revision,diagnostic);
        menubar::configure_ui_language(cfg.ui_language);
        menubar::set_dock_visible(cfg.show_in_dock);
        // 两个版本号来源必须一致：菜单栏标题读的是编译期版本，关于窗口读的是 bundle 里的
        // Info.plist。不一致过一次（菜单栏 1.0.5、关于 1.0.4），所以这里开机就报出来。
        let (bv, bb) = update::bundle_version();
        eprintln!(
            "[beek] 版本：编译期 v{}，bundle v{}（构建号 {}）{}",
            update::CURRENT_VERSION,
            bv,
            bb,
            if bv == update::CURRENT_VERSION {
                ""
            } else {
                " ⚠️ 两者不一致（发布时写版本号的时机错了）"
            }
        );
        // 事件通道先于菜单创建：菜单里的「设置 API Key / 检查更新 / 关于」
        // 都要把动作转回主循环执行
        let (tx, rx) = mpsc::channel::<UiEvent>();
        menubar::set_ui_sender(tx.clone());
        use beek::capture::native::Shortcut;
        let mut capture_shortcut = Shortcut::install(&cfg.screenshot_hotkey);
        let label = capture_shortcut.as_ref().map(Shortcut::menu_label);
        menubar::setup_status_item(&cfg, label);
        setup_app_menus(cx, tx.clone(), label);
        let mut capture=beek::capture::ui::Session::new(cx,None);
        if show_onboarding {let _=tx.send(UiEvent::OpenOnboarding);}
        if std::env::var("BEEK_TRANSLATION_SETTINGS_ON_START").is_ok() {
            let _ = tx.send(UiEvent::OpenTranslationSettings);
        }
        if std::env::var("BEEK_CACHE_SETTINGS_ON_START").is_ok() {
            let _ = tx.send(UiEvent::OpenCacheSettings);
        }
        // 编辑菜单要等 gpui 把主菜单建好之后再补上去
        menubar::install_edit_menu();
        // Retain staged updates until quit: replacing a bundle while this
        // process initializes can race resource/signature loading.
        if !update_ui_probe {
        if let Some(staged) = update::staged() {
            menubar::set_update_hint(&localization::message("更新到 v{}（退出后生效）", &[&staged.version]));
        }
        }
        menubar::dump_app_menus();
        // 诊断：直接开一次「关于」对话框，不用手点菜单（观察
        // 「Dock 图标跳 / 菜单栏变灰」这类只跟激活状态有关的行为）
        if std::env::var("BEEK_ABOUT_ON_START").is_ok() {
            let tx_about = tx.clone();
            cx.spawn(async move |_cx| {
                let _ = tx_about.send(UiEvent::OpenAbout);
            })
            .detach();
        }

        let trusted = unsafe { accessibility_sys::AXIsProcessTrusted() };
        eprintln!(
            "[beek] 辅助功能权限：{}",
            if trusted { "已授权，取词可用" } else { "未授权，取词不可用" }
        );
        if !trusted && !show_onboarding && !update_ui_probe {
            // 弹系统对话框，引导用户直接去勾选 BeeK
            unsafe { ax::prompt_accessibility() };
        }

        let selftest_mode = std::env::var("BEEK_SELFTEST").is_ok();
        if selftest_mode {
            spawn_selftest(tx.clone(), cfg.show_in_dock);
        }
        if std::env::var("BEEK_POPUP_CACHE_SELFTEST").is_ok() {
            spawn_popup_cache_selftest(tx.clone());
        }
        if !update_ui_probe {
            spawn_mouse_tracker();
            spawn_auto_update(tx.clone());
            spawn_ax_monitor(tx.clone());
        } else {
            std::thread::spawn(|| { std::thread::sleep(Duration::from_secs(20)); eprintln!("[beek] 更新窗口自检超时"); std::process::exit(2); });
        }
        if std::env::var_os("BEEK_UPDATE_CHECK_ON_START").is_some() { let _ = tx.send(UiEvent::CheckUpdate); }

        cx.spawn(async move |cx| {
            let t0 = Instant::now();
            let mut intro:Option<onboarding::OnboardingWindow>=None;
            let mut icon_win: Option<WindowHandle<IconView>> = None;
            let mut popup_win: Option<WindowHandle<PopupView>> = None;
            // 请求 id 记账：只认「当前在飞行中 / 当前展示」的那一次翻译。
            // 迟到的结果一律丢弃，否则关闭弹窗后它会被再弹回来。
            let mut presentation_gate = PresentationGate::default();
            let mut req_seq: u64 = 0;
            let mut shown: Option<u64> = None;
            // 已经写进弹窗的增量段数（自检取证用）
            let mut chunks_applied: u64 = 0;
            // 弹窗几何 + 上一次采样的鼠标按键掩码：用于「点击弹窗外部关闭」
            let mut popup_geom: Option<PopupGeom> = None;
            let mut prev_buttons: Option<i64> = None;
            // 正在拖动弹窗时记着「鼠标相对窗口左上角的偏移」（Cocoa 坐标）
            let mut drag: Option<(f64, f64)> = None;
            let mut update_operation = update_ui::Operation::Idle;
            let mut update_prompt: Option<update_ui::Prompt> = None;
            let mut update_probe = update_ui_probe.then(update_ui::Probe::new);
            loop {
                if beek::capture::native::Shortcut::take(){let _=tx.send(UiEvent::ScreenshotTranslate);}
                let mut capture_copy=None;
                capture.tick(cx,|text|move||{
                    let cfg=config::read_config()?;
                    translate::TranslationRequest::from_config(&cfg,&text,false).map(|r|r.into_capture_request())
                },|text|capture_copy=Some(text));
                if let Some(text)=capture_copy {
                    let _=cx.update(|app|app.write_to_clipboard(ClipboardItem::new_string(text)));
                    clipboard::note_own_write();
                }
                if let Some(choice) = update_prompt.as_mut().and_then(|prompt| prompt.take_choice()) {
                    update_prompt = None;
                    match choice {
                        update_ui::Choice::Dismiss => {},
                        update_ui::Choice::Open(url) => update::open_url(&url),
                        update_ui::Choice::Prepare(release) => {
                            if update_operation.begin(update_ui::Operation::Preparing) {
                                show_update_prompt(&mut update_prompt, update_operation.progress());
                                menubar::set_update_hint(localization::tr("正在下载更新…"));
                                prepare_manual_update(tx.clone(), release);
                            }
                        },
                        update_ui::Choice::Install(app, version) => {
                            match update::install_script(&app, &version).and_then(|script| update::run_script(&script)) {
                                Ok(()) => std::process::exit(0),
                                Err(error) => show_update_prompt(&mut update_prompt, update_ui::failed(&error)),
                            }
                        },
                    }
                }
                if let Some(window)=intro.as_mut() {window.refresh();}
                while let Ok(ev) = rx.try_recv() {
                    match ev {
                        UiEvent::ScreenshotTranslate=>{
                            shown=None;close_icon_window(cx,&mut icon_win);close_window(cx,&mut popup_win);popup_geom=None;
                            capture.begin(cx);
                        }
                        UiEvent::ScreenshotShortcutSettings=>{
                            let old=config::load().screenshot_hotkey;
                            if let Some(next)=dialogs::screenshot_shortcut(&old) {
                                if !next.is_empty() && Shortcut::parse(&next).is_none() {
                                    dialogs::alert("截图快捷键未保存","请输入修饰键和一个英文字母，例如 Cmd+Alt+X。清空可停用。",&["好"]);
                                    continue;
                                }
                                drop(capture_shortcut.take());
                                capture_shortcut=Shortcut::install(&next);
                                let saved=if !next.is_empty() && capture_shortcut.is_none() {
                                    Err("快捷键注册失败，菜单栏中的截图入口仍可使用。".into())
                                } else {config::save_screenshot_hotkey(next)};
                                if let Err(error)=saved {
                                    drop(capture_shortcut.take());
                                    capture_shortcut=Shortcut::install(&old);
                                    dialogs::alert("截图快捷键未保存",&error,&["好"]);
                                }
                                let label = capture_shortcut.as_ref().map(Shortcut::menu_label);
                                menubar::refresh_screenshot_shortcut(label);
                                let _ = cx.update(|app| refresh_app_menus(app, label));
                                menubar::install_edit_menu();
                            }
                        }
                        UiEvent::OpenOnboarding=>{
                            shown=None;close_icon_window(cx,&mut icon_win);close_window(cx,&mut popup_win);popup_geom=None;
                            if let Some(window)=intro.as_ref() {window.show();} else {intro=Some(onboarding::OnboardingWindow::new(tx.clone()));}
                        },
                        UiEvent::SetTranslationTarget(target)=>{
                            match config::save_translation_target(target) {
                                Ok(())=>{shown=None;close_icon_window(cx,&mut icon_win);close_window(cx,&mut popup_win);popup_geom=None;menubar::refresh_language_menus(&config::load());if let Some(window)=intro.as_mut(){window.target_changed();}},
                                Err(error)=>{dialogs::alert("语言设置未保存",&error,&["好"]);menubar::refresh_language_menus(&config::load());if let Some(window)=intro.as_mut(){window.presentation_changed();}}
                            }
                        },
                        UiEvent::SetUiLanguage(language)=>{
                            match config::save_ui_language(language) {
                                Ok(())=>{menubar::configure_ui_language(language);menubar::refresh_ui_language(&config::load());let label=capture_shortcut.as_ref().map(Shortcut::menu_label);menubar::refresh_screenshot_shortcut(label);let _=cx.update(|app|refresh_app_menus(app,label));menubar::install_edit_menu();close_window(cx,&mut popup_win);popup_geom=None;if let Some(window)=intro.as_mut(){window.presentation_changed();}},
                                Err(error)=>{dialogs::alert("语言设置未保存",&error,&["好"]);menubar::refresh_language_menus(&config::load());if let Some(window)=intro.as_mut(){window.presentation_changed();}}
                            }
                        },
                        UiEvent::OnboardingTrialDone(id,result)=>{if let Some(window)=intro.as_mut(){window.finish_trial(id,result);}},
                        UiEvent::OnboardingAction(action)=>{
                            use onboarding::Action;
                            match action {
                                Action::Closed=>{intro.take();},
                                Action::Welcome|Action::Usage|Action::Services|Action::Ready|Action::Next|Action::Back=>{if let Some(window)=intro.as_mut(){window.navigate(action);}},
                                Action::Demo=>{if let Some(window)=intro.as_mut(){window.demo();}},
                                Action::Console=>onboarding::OnboardingWindow::open_console(),
                                Action::Guide=>onboarding::OnboardingWindow::open_guide(),
                                Action::Permissions=>menubar::open_accessibility_panel(),
                                Action::Trial=>{if let Some(window)=intro.as_mut(){window.trial();}},
                                Action::Finish|Action::Skip=>{
                                    match config::finish_onboarding() {Ok(())=>{intro.take();},Err(message)=>{if let Some(window)=intro.as_mut(){window.message(message);}}}
                                },
                                Action::Configure|Action::Other=>{
                                    let cfg=config::load();
                                    let picked=if matches!(action,Action::Configure) {dialogs::doubao_settings_dialog(&cfg)}else{dialogs::translation_settings_dialog(&cfg)};
                                    if let Some((engine,provider))=picked {
                                        match config::save_engine_settings(engine,provider) {
                                            Ok(())=>{
                                                shown=None;close_icon_window(cx,&mut icon_win);close_window(cx,&mut popup_win);popup_geom=None;
                                                menubar::set_translation_engine(engine);
                                                if let Some(window)=intro.as_mut(){window.settings_changed();}
                                            },
                                            Err(message)=>{if let Some(window)=intro.as_mut(){window.message(message);}},
                                        }
                                    }
                                    if let Some(window)=intro.as_ref(){window.show();}
                                },
                            }
                        },
                        UiEvent::PopupCacheProbe { windows, cached, finish } => {
                            assert_eq!(menubar::popup_window_count(), windows, "popup visibility regression");
                            if cached {
                                assert!(translate::TranslationRequest::prepare(POPUP_CACHE_SAMPLE, false)
                                    .ok().and_then(|r| r.cached()).is_some(), "completed translation was not cached");
                            }
                            eprintln!("[beek-smoke] PASS windows={} cache_checked={} finish={}", windows, cached, finish);
                            if finish { let _ = cx.update(|cx| cx.quit()); }
                        }
                        UiEvent::ShowIcon(b, text, press) => {
                            if capture.framing(){continue;}
                            if !presentation_gate.accepts(press, &text) { continue; }
                            // 发现候选选区只更新按钮。AX 的恢复/变化不能关掉当前译文；
                            // 点击新按钮才会切换请求与结果窗口。
                            close_icon_window(cx, &mut icon_win);
                            if icon_win.is_none() {
                                icon_win = open_icon_window(cx, b, text, press, tx.clone());
                                // 记下窗口真实的 frame：算出来的位置和系统实际摆放的位置
                                // 可能不一致（比如被 AppKit 挪走），排查「图标飘走」时要能分辨
                                if let Some(w) = icon_win.as_ref() {
                                    if let Ok(actual) = w.update(cx, |_v, window, _cx| {
                                        let bo = window.bounds();
                                        (
                                            f32::from(bo.origin.x),
                                            f32::from(bo.origin.y),
                                            f32::from(bo.size.width),
                                            f32::from(bo.size.height),
                                        )
                                    }) {
                                        eprintln!(
                                            "[beek] 图标窗口实际 frame：({:.0}, {:.0}) {:.0}x{:.0}",
                                            actual.0, actual.1, actual.2, actual.3
                                        );
                                    }
                                }
                            }
                        }
                        UiEvent::HideIcon => {
                            close_icon_window(cx, &mut icon_win);
                        }
                        UiEvent::StartTranslate(text, b) => {
                            // 用户点了我们自己的图标：那一下的坐标就在我們窗口上，
                            // AX 轮询拿着它会问到我们自己（死锁），先置宽限
                            ax::pulse_self_ui();
                            presentation_gate.consume(mouse_track().lock().unwrap().press_seq, &text);
                            // IconView 的 loading 标记已在 mouse-down 当刻抑制重复点击。
                            // 另一个新按钮的明确点击可以切换仍在输出中的翻译。
                            req_seq += 1;
                            let id = req_seq;
                            shown = Some(id);
                            chunks_applied = 0;
                            close_icon_window(cx, &mut icon_win);
                            close_window(cx, &mut popup_win);
                            popup_geom = None;
                            let request = translate::TranslationRequest::prepare(&text, translate::is_single_word(&text));
                            let word = request.as_ref().ok().filter(|r| r.is_dictionary()).map(|_| text.clone());
                            let cached = request.as_ref().ok().and_then(|r| r.cached());
                            let content = match (&request, &cached) {
                                (_, Some(result)) => PopupContent::Result(result.clone()),
                                (Err(error), _) => PopupContent::Error(error.clone()),
                                _ => PopupContent::Loading,
                            };
                            // 缓存命中时第一帧就是完整正文，无需创建网络线程。
                            let opened = open_popup_window(cx, content, b, word);
                            if let Some((w, geom)) = opened {
                                // 立刻按当前内容量高度（缓存结果或「翻译中…」）
                                popup_geom = Some(sync_popup_geometry(cx, &w, geom));
                                popup_win = Some(w);
                            }
                            // 忽略「开弹窗那一刻还按着的鼠标」，否则点图标的那一下会立刻把它关掉
                            prev_buttons = None;
                            eprintln!("[beek] +{}ms 点击图标 → 弹窗立即显示（id={}）", ms(t0), id);
                            if cached.is_some() || request.is_err() {
                                eprintln!("[beek] 翻译直接展示：cache_hit={}", cached.is_some());
                                continue;
                            }
                            let request = request.unwrap();
                            let tx2 = tx.clone();
                            std::thread::spawn(move || {
                                let started = Instant::now();
                                let mut first_at: Option<u128> = None;
                                let mut on_chunk = |chunk: &str| {
                                    if first_at.is_none() {
                                        first_at = Some(started.elapsed().as_millis());
                                    }
                                    let _ = tx2.send(UiEvent::TranslateChunk(id, chunk.to_string()));
                                };
                                let result = request.stream(&mut on_chunk);
                                let _ = tx2.send(UiEvent::TranslateDone(id, result));
                                eprintln!(
                                    "[beek] +{}ms 翻译线程结束（id={}，首字 {}ms，总 {}ms）",
                                    ms(t0),
                                    id,
                                    match first_at {
                                        Some(v) => format!("{}", v),
                                        None => "无".to_string(),
                                    },
                                    started.elapsed().as_millis()
                                );
                            });
                        }
                        UiEvent::TranslateChunk(id, chunk) => {
                            if Some(id) != shown {
                                continue;
                            }
                            if let Some(w) = &popup_win {
                                let ok = w
                                    .update(cx, |view, _window, vcx| {
                                        match &mut view.content {
                                            PopupContent::Result(s) => s.push_str(&chunk),
                                            _ => view.content = PopupContent::Result(chunk),
                                        }
                                        vcx.notify();
                                    })
                                    .is_ok();
                                if ok {
                                    chunks_applied += 1;
                                    // 内容变长了 → 重算高度（向下长 / 向上长）
                                    if let Some(g) = popup_geom {
                                        popup_geom = Some(sync_popup_geometry(cx, w, g));
                                    }
                                }
                            }
                        }
                        UiEvent::TranslateDone(id, result) => {
                            if Some(id) != shown {
                                eprintln!("[beek] +{}ms 丢弃过期翻译结果（id={}）", ms(t0), id);
                                continue;
                            }
                            let mut applied = false;
                            if let Some(w) = &popup_win {
                                let content = match result {
                                    Ok(r) => PopupContent::Result(r),
                                    Err(e) => PopupContent::Error(e),
                                };
                                applied = w
                                    .update(cx, |view, _window, vcx| {
                                        view.content = content;
                                        vcx.notify();
                                    })
                                    .is_ok();
                            }
                            if applied {
                                if let Some(g) = popup_geom {
                                    if let Some(w) = popup_win.as_ref() {
                                        popup_geom = Some(sync_popup_geometry(cx, w, g));
                                    }
                                }
                                // 自检模式：结果一落地立刻走一次复制，避免等待期间被外部点击打断
                                if selftest_mode {
                                    if let Some(w) = popup_win.as_ref() {
                                        let copied = w.update(cx, |view, _window, vcx| view.copy(vcx)).unwrap_or(false);
                                        eprintln!("[beek] +{}ms 自检：结果复制（copied={}）", ms(t0), copied);
                                    }
                                }
                                eprintln!(
                                    "[beek] +{}ms 译文写入弹窗（id={}，已流式写入 {} 段）",
                                    ms(t0),
                                    id,
                                    chunks_applied
                                );
                            } else {
                                eprintln!("[beek] +{}ms 弹窗已不在，结果丢弃（id={}）", ms(t0), id);
                            }
                        }
                        UiEvent::CopyResult => {
                            // 自检：走 PopupView 的真实复制逻辑（和点「复制」按钮同一条路径）
                            if let Some(w) = &popup_win {
                                let ok = w
                                    .update(cx, |view, _window, vcx| view.copy(vcx))
                                    .unwrap_or(false);
                                eprintln!("[beek] +{}ms 复制译文到剪贴板（ok={}）", ms(t0), ok);
                            } else {
                                eprintln!("[beek] +{}ms 复制请求：弹窗已不在，跳过", ms(t0));
                            }
                        }
                        UiEvent::DragTest(x, y_top) => {
                            // 自检：主线程上走一次真实的窗口移动（拖动条拖动用的就是它）
                            let ok = menubar::popup_window_move(x, y_top);
                            eprintln!(
                                "[beek] +{}ms 自检：主线程移动弹窗到 Cocoa ({:.0}, {:.0}) → {}（期望 true）",
                                ms(t0),
                                x,
                                y_top,
                                ok
                            );
                            menubar::dump_windows("自检：真实拖动之后（期望 x=520、frame 上沿=700）");
                        }
                        UiEvent::OpenTranslationSettings => {
                            if let Some((engine, provider)) = dialogs::translation_settings_dialog(&config::load()) {
                                match config::save_engine_settings(engine, provider) {
                                    Ok(()) => {
                                        shown = None;
                                        close_window(cx, &mut popup_win);
                                        close_icon_window(cx, &mut icon_win);
                                        popup_geom = None;
                                        menubar::set_translation_engine(engine);
                                        if let Some(window)=intro.as_mut(){window.settings_changed();}
                                    },
                                    Err(error) => { dialogs::alert("翻译服务未保存", &error, &["好"]); }
                                }
                            }
                        }
                        UiEvent::OpenAutomationSettings => automation::choose_browser(tx.clone()),
                        UiEvent::AutomationPermissionDone(name, status) => automation::show_result(name, status),
                        UiEvent::OpenCacheSettings => {
                            let current = config::load().translation_cache;
                            if let Some(settings) = dialogs::cache_settings_dialog(current) {
                                match config::save_cache_settings(settings) {
                                    Ok(()) => translate::configure_cache(settings),
                                    Err(error) => { dialogs::alert("缓存设置未保存", &error, &["好"]); }
                                }
                            }
                        }
                        UiEvent::OpenKeySettings => {
                            // AppKit 对话框只能在主线程弹，这里就是主线程
                            let cur = config::load().provider(config::ARK);
                            let cur_model = cur.model.clone().unwrap_or_default();
                            match dialogs::key_settings_dialog(cur.api_key.clone(), cur_model) {
                                Some(input) => {
                                    let key = input.api_key.clone();
                                    let model = input.model.clone();
                                    config::update(|c| {
                                        let mut provider = c.provider(config::ARK);
                                        provider.api_key = key.clone();
                                        provider.model = if model.is_empty() { None } else { Some(model.clone()) };
                                        c.set_provider(config::ARK, provider);
                                    });
                                    eprintln!(
                                        "[beek] +{}ms 已保存 API Key（长度 {}，模型 {}）到 {}",
                                        ms(t0),
                                        key.chars().count(),
                                        if model.is_empty() { "默认".to_string() } else { model.clone() },
                                        config::config_path().display()
                                    );
                                    if key.is_empty() {
                                        dialogs::alert(
                                            "已清空 API Key",
                                            "配置里没有 Key 了。取词翻译将回落到环境变量 BEEK_ARK_KEY；\
                                             两者都没有时会提示「未配置 API Key」。",
                                            &["好"],
                                        );
                                    } else {
                                        dialogs::alert(
                                            "已保存",
                                            "翻译会立即使用新的 Key，不需要重启。",
                                            &["好"],
                                        );
                                    }
                                }
                                None => eprintln!("[beek] +{}ms 设置 API Key：用户取消", ms(t0)),
                            }
                        }
                        UiEvent::OpenAbout => {
                            match dialogs::about_dialog() {
                                0 => {
                                    let _ = tx.send(UiEvent::CheckUpdate);
                                }
                                1 => update::open_url(update::README_URL),
                                _ => {}
                            }
                        }
                        UiEvent::CheckUpdate => {
                            if !update_operation.begin(update_ui::Operation::Checking) {
                                if update_prompt.is_none() { show_update_prompt(&mut update_prompt, update_operation.progress()); }
                                continue;
                            }
                            show_update_prompt(&mut update_prompt, update_operation.progress());
                            menubar::set_update_hint(localization::tr("正在检查更新…"));
                            eprintln!("[beek] 检查更新：开始，当前 v{}", update::CURRENT_VERSION);
                            let result_tx = tx.clone();
                            let failure_tx = tx.clone();
                            if let Err(error) = std::thread::Builder::new().name("beek-update-check".into()).spawn(move || {
                                let result = update::check();
                                match &result {
                                    Ok(Some(release)) => eprintln!("[beek] 检查更新：远端 {}", release.tag),
                                    Ok(None) => eprintln!("[beek] 检查更新：没有 release"),
                                    Err(error) => eprintln!("[beek] 检查更新失败：{error}"),
                                }
                                let _ = result_tx.send(UiEvent::UpdateChecked(result));
                            }) { let _ = failure_tx.send(UiEvent::UpdateChecked(Err(error.to_string()))); }
                        },
                        UiEvent::UpdateChecked(result) => {
                            update_operation = update_ui::Operation::Idle;
                            reset_update_hint();
                            show_update_prompt(&mut update_prompt, update_ui::checked(result));
                            if let Ok(path) = std::env::var("BEEK_UPDATE_LIVE_REPORT") {
                                if let Some(prompt) = update_prompt.as_ref() { let _ = std::fs::write(path, prompt.native_state().to_string()); }
                            }
                        },
                        UiEvent::UpdatePrepared(app, version) => {
                            update_operation = update_ui::Operation::Idle;
                            reset_update_hint();
                            show_update_prompt(&mut update_prompt, update_ui::prepared(app, version));
                        },
                        UiEvent::UpdateStaged(version) => {
                            if update_operation == update_ui::Operation::Idle {
                                menubar::set_update_hint(&localization::message("更新到 v{}（退出后生效）", &[&version]));
                            }
                        },
                        UiEvent::UpdateFailed(error) => {
                            update_operation = update_ui::Operation::Idle;
                            reset_update_hint();
                            show_update_prompt(&mut update_prompt, update_ui::failed(&error));
                        },
                        UiEvent::ClosePopup => {
                            let was = shown.take();
                            // 作废在飞行中的翻译：关闭之后不再被迟到的结果弹回来
                            close_window(cx, &mut popup_win);
                            popup_geom = None;
                            eprintln!(
                                "[beek] +{}ms 关闭弹窗（id={:?}，已流式写入 {} 段）",
                                ms(t0),
                                was,
                                chunks_applied
                            );
                        }
                    }
                }
                if let Some(probe) = update_probe.as_mut() {
                    if probe.tick(&update_prompt, update_operation, &tx) {
                        let _ = cx.update(|app| app.quit());
                        return;
                    }
                }
                expire_icon_window(cx, &mut icon_win, &mut presentation_gate);
                // 「点击弹窗外部关闭」+「按住拖动条拖动弹窗」：弹窗是 focus:false 的
                // 非激活窗口，点它外面/拖它都不会产生可用的窗口事件（gpui 的 mac 平台
                // 也没有拖动窗口的 API），所以两件事都靠主动轮询全局鼠标状态来做。
                if let Some(g) = popup_geom {
                    let rect = g.card_cocoa();
                    let handle = drag_handle_cocoa(&g);
                    let (mx, my, buttons) = mouse::state();
                    // 鼠标按在我们自己的卡片上：同上面的理由，先置 AX 宽限
                    if prev_buttons == Some(0)
                        && buttons != 0
                        && mx >= rect.0
                        && mx <= rect.0 + rect.2
                        && my >= rect.1
                        && my <= rect.1 + rect.3
                    {
                        ax::pulse_self_ui();
                    }
                    match prev_buttons {
                        // 第一次采样只记状态，不判定
                        None => prev_buttons = Some(buttons),
                        Some(prev) => {
                            if let Some((off_x, off_y)) = drag {
                                if buttons == 0 {
                                    drag = None;
                                    eprintln!(
                                        "[beek] +{}ms 拖动结束：弹窗左上角 ({:.0}, {:.0})",
                                        ms(t0),
                                        g.x,
                                        g.y
                                    );
                                } else {
                                    // 窗口左上角 = 鼠标位置 - 按下时的偏移
                                    let nx = mx - off_x;
                                    let ntop = my - off_y;
                                    if menubar::popup_window_move(nx, ntop) {
                                        // 窗口已经被 AppKit 挪走了，几何记录必须跟上，
                                        // 否则「弹窗外部」的判定矩形还留在原地
                                        popup_geom = Some(
                                            g.with_origin(nx as f32, (g.dh as f64 - ntop) as f32),
                                        );
                                    }
                                }
                            } else if drag_starts(prev, buttons, mx, my, handle) {
                                // 记下「鼠标相对窗口左上角」的偏移，拖动时才不会跳
                                let (dx, dy) = (
                                    mx - g.x as f64,
                                    my - (g.dh as f64 - g.y as f64),
                                );
                                drag = Some((dx, dy));
                                eprintln!(
                                    "[beek] +{}ms 按住拖动条 → 开始拖动弹窗（鼠标 {:.0},{:.0}，窗口 ({:.0},{:.0})）",
                                    ms(t0),
                                    mx,
                                    my,
                                    g.x,
                                    g.y
                                );
                            } else if should_close_on_press(prev, buttons, mx, my, rect)
                                && !popup_win.as_ref().and_then(|w| w.update(cx, |view, _, _| view.pin.is_pinned()).ok()).unwrap_or(false) {
                                eprintln!(
                                    "[beek] +{}ms 在弹窗外部按下鼠标（{:.0},{:.0}，弹窗 ({:.0},{:.0},{:.0}x{:.0})）→ 关闭",
                                    ms(t0),
                                    mx,
                                    my,
                                    rect.0,
                                    rect.1,
                                    rect.2,
                                    rect.3
                                );
                                shown = None;
                                close_window(cx, &mut popup_win);
                                popup_geom = None;
                            }
                            prev_buttons = Some(buttons);
                        }
                    }
                } else {
                    prev_buttons = None;
                    drag = None;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
            }
        })
        .detach();
    });
}

#[cfg(test)]
mod minimal_translation_tests {
    use super::{PopupContent, PopupView};
    fn popup(word: Option<&str>, content: PopupContent) -> PopupView {
        PopupView::new(content, word.map(str::to_owned), false, 320.)
    }
    #[test]
    fn only_real_dictionary_results_split_a_complete_pronunciation_line() {
        let raw = "读音：/wɜːd/\n- n. 单词";
        assert_eq!(popup(None, PopupContent::Result(raw.into())).pron_and_body(), (None, raw.into()));
        assert_eq!(popup(Some("word"), PopupContent::Result(raw.into())).pron_and_body(), (Some("/wɜːd/".into()), "- n. 单词".into()));
        let partial = "读音：/wɜ";
        assert_eq!(popup(Some("word"), PopupContent::Result(partial.into())).pron_and_body(), (None, partial.into()));
    }
    #[test]
    fn copy_rejects_loading_error_and_raw_whitespace_but_keeps_partial_results() {
        for content in [PopupContent::Loading, PopupContent::Error("synthetic failure".into()), PopupContent::Result(String::new()), PopupContent::Result(" \n\t\u{3000}".into())] {
            assert!(popup(Some("word"), content).copy_text().is_none());
        }
        for (word, raw, expected) in [
            (None, "读音：not a dictionary\nordinary translation", "读音：not a dictionary\nordinary translation"),
            (Some("word"), "读音：/wɜ", "word\n读音：/wɜ"),
            (Some("word"), "读音：/wɜːd/\n- n. 单词", "word  /wɜːd/\n- n. 单词"),
            (Some("word"), "- n. 单词", "word\n- n. 单词"),
            (Some("word"), "读音：/wɜːd/\n", "word  /wɜːd/\n"),
        ] { assert_eq!(popup(word, PopupContent::Result(raw.into())).copy_text().as_deref(), Some(expected)); }
    }
}
