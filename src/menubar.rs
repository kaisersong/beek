// BeeK 菜单栏模块 — NSStatusItem + Dock 显示策略
use crate::config::{self, Config};
use crate::icons;
use cocoa::base::{id, nil};
use cocoa::foundation::{NSPoint, NSString, NSSize, NSUInteger};
use objc::declare::ClassDecl;
use objc::runtime::{Class, Object, Sel, YES};
use objc::{class, msg_send, sel, sel_impl};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, OnceLock};

const POLICY_REGULAR: i64 = 0;
const POLICY_ACCESSORY: i64 = 1;

/// 「在 Dock 中显示」菜单项地址，供自检时模拟点击（0 表示尚未创建）
static ENGINE_SETTINGS_ITEM: AtomicUsize = AtomicUsize::new(0);
static TARGET_ITEM: AtomicUsize = AtomicUsize::new(0);
static UI_LANGUAGE_ITEM: AtomicUsize = AtomicUsize::new(0);
static SCREENSHOT_ITEM: AtomicUsize = AtomicUsize::new(0);
use beek::core::localization::{self,UiLanguage};
use crate::config::TargetLanguage;

static TOGGLE_ITEM: AtomicUsize = AtomicUsize::new(0);

/// 主循环的事件发送端：菜单里那些「要开窗口 / 要发网络请求」的动作
/// （设置 Key、检查更新、关于）都通过它转交给主循环执行。
/// 菜单动作本身就在主线程，但需要 GPUI 上下文或后台线程的活儿不能直接干。
static UI_TX: OnceLock<mpsc::Sender<crate::UiEvent>> = OnceLock::new();

/// 由 main 在创建完通道后调用一次
pub fn set_ui_sender(tx: mpsc::Sender<crate::UiEvent>) {
    let _ = UI_TX.set(tx);
}

/// 把菜单动作转成主循环事件；通道还没就绪时只记日志（不应发生）
fn send_event(ev: crate::UiEvent) {
    match UI_TX.get() {
        Some(tx) => {
            let _ = tx.send(ev);
        }
        None => eprintln!("[beek] ⚠️ 主循环通道尚未就绪，菜单动作被丢弃"),
    }
}

pub fn screenshot_title(shortcut: Option<&str>) -> String {
    let title = localization::tr("截图翻译…");
    shortcut.map_or_else(|| title.to_owned(), |keys| format!("{title}  {keys}"))
}

pub fn refresh_screenshot_shortcut(shortcut: Option<&str>) {
    let _pool = crate::macos_runtime::AutoreleasePool::new();
    let item = SCREENSHOT_ITEM.load(Ordering::SeqCst) as id;
    if item != nil {
        let _: () = unsafe { msg_send![item, setTitle:nsstr(&screenshot_title(shortcut))] };
    }
}

/// 当前激活策略：0=Regular（有 Dock 图标）1=Accessory（仅菜单栏）
pub fn activation_policy() -> i64 {
    unsafe {
        let app: id = msg_send![class!(NSApplication), sharedApplication];
        let policy: i64 = msg_send![app, activationPolicy];
        policy
    }
}

/// 「在 Dock 中显示」菜单项的勾选状态：0=未勾选 1=已勾选
pub fn toggle_item_state() -> i64 {
    unsafe {
        let item = TOGGLE_ITEM.load(Ordering::SeqCst) as id;
        if item == nil {
            return -1;
        }
        let state: i64 = msg_send![item, state];
        state
    }
}

/// 自检用：走真实菜单项 target/action 触发一次「在 Dock 中显示」切换，返回切换后的 activationPolicy
pub fn trigger_dock_toggle() -> i64 {
    unsafe {
        let item = TOGGLE_ITEM.load(Ordering::SeqCst) as id;
        if item == nil {
            return -1;
        }
        let app: id = msg_send![class!(NSApplication), sharedApplication];
        let target: id = msg_send![item, target];
        let action: Sel = msg_send![item, action];
        let _: () = msg_send![app, sendAction: action to: target from: item];
        activation_policy()
    }
}

/// 自检用：打印菜单栏菜单的全部条目（标题 / 勾选 / 是否可用）
pub fn dump_menu() {
    unsafe {
        let item = TOGGLE_ITEM.load(Ordering::SeqCst) as id;
        if item == nil {
            eprintln!("[beek] 菜单未创建");
            return;
        }
        let menu: id = msg_send![item, menu];
        let count: usize = msg_send![menu, numberOfItems];
        eprintln!("[beek] 菜单栏菜单共 {} 项：", count);
        for i in 0..count {
            let mi: id = msg_send![menu, itemAtIndex: i];
            let title: id = msg_send![mi, title];
            let title_ptr: *const std::os::raw::c_char = msg_send![title, UTF8String];
            let title_s = if title_ptr.is_null() {
                "?".to_string()
            } else {
                std::ffi::CStr::from_ptr(title_ptr).to_string_lossy().into_owned()
            };
            let state: i64 = msg_send![mi, state];
            let enabled: i8 = msg_send![mi, isEnabled];
            // 图标也报出来：菜单项上是真挂了图（而不是只写了标题）
            let img: id = msg_send![mi, image];
            let has_img = if img == nil { "无" } else { "有" };
            eprintln!(
                "[beek]   [{}] 「{}」勾选={} 可用={} 图标={}",
                i,
                title_s,
                state,
                enabled != 0,
                has_img
            );
        }
    }
}

/// 自检用：打印 NSApp 当前所有窗口（类名 / 可见性 / 层级 / Cocoa 坐标 frame）
pub fn dump_windows(tag: &str) {
    unsafe {
        let app: id = msg_send![class!(NSApplication), sharedApplication];
        let windows: id = msg_send![app, windows];
        let count: usize = msg_send![windows, count];
        eprintln!("[beek] {}：NSApp 共 {} 个窗口", tag, count);
        for i in 0..count {
            let w: id = msg_send![windows, objectAtIndex: i];
            let frame: cocoa::foundation::NSRect = msg_send![w, frame];
            let visible: i8 = msg_send![w, isVisible];
            let level: i64 = msg_send![w, level];
            let cls: id = msg_send![w, class];
            let desc: id = msg_send![cls, description];
            let cls_ptr: *const std::os::raw::c_char = msg_send![desc, UTF8String];
            let cls_name = if cls_ptr.is_null() {
                "?".to_string()
            } else {
                std::ffi::CStr::from_ptr(cls_ptr).to_string_lossy().into_owned()
            };
            eprintln!(
                "[beek]   窗口[{}] {} visible={} level={} frame=({:.0}, {:.0}, {:.0}, {:.0})",
                i,
                cls_name,
                visible != 0,
                level,
                frame.origin.x,
                frame.origin.y,
                frame.size.width,
                frame.size.height
            );
        }
    }
}

/// 把弹窗窗口的左上角移到 Cocoa 屏幕坐标 (x, y_top)，返回是否找到并移动了窗口。
///
/// gpui 0.2.2 的 mac 平台没有移动窗口的 API：`Div::window_control_area(Drag)` 在
/// mac/window.rs 里的 `on_hit_test_window_control` 是空实现（只有 Windows 用它做 HTCAPTION），
/// 所以只能绕过 gpui，直接对 AppKit 的窗口下手。这里按宽度 + isVisible 认出「当前显示的那个」
/// 弹窗（宽度区分弹窗与图标窗口；isVisible 排除已关闭的旧弹窗，它们的 NSWindow 还在 NSApp.windows
/// 里），再用 setFrameTopLeftPoint —— 不需要任何额外权限。
///
/// 必须在主线程调用：AppKit 的窗口事务（NSWMWindowCoordinator）在别的线程上会直接让进程
/// trap 掉（实测 EXC_BREAKPOINT / SIGTRAP，见 2026-10-14 的崩溃报告）。
pub fn popup_window_move(x: f64, y_top: f64) -> bool {
    if !is_main_thread() {
        eprintln!("[beek] ⚠️ popup_window_move 只能在主线程调用，本次移动已忽略");
        debug_assert!(false, "popup_window_move 必须在主线程调用");
        return false;
    }
    unsafe {
        let app: id = msg_send![class!(NSApplication), sharedApplication];
        let windows: id = msg_send![app, windows];
        let count: usize = msg_send![windows, count];
        for i in 0..count {
            let w: id = msg_send![windows, objectAtIndex: i];
            let frame: cocoa::foundation::NSRect = msg_send![w, frame];
            let visible: i8 = msg_send![w, isVisible];
            if visible != 0 && (frame.size.width - crate::POPUP_W as f64).abs() < 1.0 {
                let p = NSPoint::new(x, y_top);
                let _: () = msg_send![w, setFrameTopLeftPoint: p];
                return true;
            }
        }
        false
    }
}

/// 当前线程是不是主线程（AppKit 的窗口操作只允许在主线程做）
fn is_main_thread() -> bool {
    extern "C" {
        fn pthread_main_np() -> i32;
    }
    unsafe { pthread_main_np() != 0 }
}

/// 当前可见的翻译弹窗个数（按弹窗宽度识别，自检用）。
/// 高度是按内容变的，所以只能靠宽度区分（图标窗口只有 32pt 宽）。
pub fn popup_window_count() -> usize {
    unsafe {
        let app: id = msg_send![class!(NSApplication), sharedApplication];
        let windows: id = msg_send![app, windows];
        let count: usize = msg_send![windows, count];
        let mut found = 0usize;
        for i in 0..count {
            let w: id = msg_send![windows, objectAtIndex: i];
            let frame: cocoa::foundation::NSRect = msg_send![w, frame];
            let visible: i8 = msg_send![w, isVisible];
            if visible != 0 && (frame.size.width - crate::POPUP_W as f64).abs() < 1.0 {
                found += 1;
            }
        }
        found
    }
}

/// 切换 Dock 图标显示。Accessory = 只保留菜单栏图标，不在 Dock 显示。
pub fn set_dock_visible(visible: bool) {
    unsafe {
        let app: id = msg_send![class!(NSApplication), sharedApplication];
        let policy = if visible { POLICY_REGULAR } else { POLICY_ACCESSORY };
        let _: () = msg_send![app, setActivationPolicy: policy];
        let cur: i64 = msg_send![app, activationPolicy];
        eprintln!(
            "[beek] Dock 图标：{}（activationPolicy={}，0=显示 1=隐藏）",
            if visible { "显示" } else { "隐藏" },
            cur
        );
    }
}

unsafe fn nsstr(s: &str) -> id {
    let value=NSString::alloc(nil).init_str(localization::tr(s));
    let _:id=msg_send![value,autorelease];
    value
}

pub fn configure_ui_language(language:UiLanguage) {
    let _pool=crate::macos_runtime::AutoreleasePool::new();
    unsafe {
        let list:id=msg_send![class!(NSLocale),preferredLanguages];
        let count:usize=msg_send![list,count];
        let system=if count>0 {let s:id=msg_send![list,objectAtIndex:0usize];let p:*const std::os::raw::c_char=msg_send![s,UTF8String];if p.is_null(){"en".into()}else{std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()}}else{"en".into()};
        localization::configure(language,&system);
    }
}
extern "C" fn choose_target(_this:&Object,_sel:Sel,sender:id) {
    let index:usize=unsafe{msg_send![sender,tag]};
    if let Some(language)=TargetLanguage::ALL.get(index){send_event(crate::UiEvent::SetTranslationTarget(*language));}
}
extern "C" fn choose_ui_language(_this:&Object,_sel:Sel,sender:id) {
    let index:usize=unsafe{msg_send![sender,tag]};
    if let Some(language)=UiLanguage::ALL.get(index){send_event(crate::UiEvent::SetUiLanguage(*language));}
}
pub fn refresh_language_menus(cfg:&Config) {
    if !is_main_thread(){return;}
    let _pool=crate::macos_runtime::AutoreleasePool::new();
    unsafe {
        for (address,title,selected) in [
            (TARGET_ITEM.load(Ordering::SeqCst),format!("{}{}",localization::tr("翻译为："),localization::tr(cfg.translation_target.label())),TargetLanguage::ALL.iter().position(|v|*v==cfg.translation_target).unwrap_or(0)),
            (UI_LANGUAGE_ITEM.load(Ordering::SeqCst),format!("{}{}",localization::tr("界面语言："),localization::tr(cfg.ui_language.label())),UiLanguage::ALL.iter().position(|v|*v==cfg.ui_language).unwrap_or(0))] {
            let item=address as id;if item==nil{continue;}
            let _:()=msg_send![item,setTitle:nsstr(&title)];
            let sub:id=msg_send![item,submenu];let count:usize=msg_send![sub,numberOfItems];
            for i in 0..count {let row:id=msg_send![sub,itemAtIndex:i];let _:()=msg_send![row,setState:if i==selected{1i64}else{0i64}];}
        }
    }
}
/// Relabel the existing status menu in place, retaining its bounded ownership tree.
pub fn refresh_ui_language(cfg:&Config) {
    unsafe fn walk(menu:id) {
        let count:usize=msg_send![menu,numberOfItems];
        for i in 0..count {
            let row:id=msg_send![menu,itemAtIndex:i];
            let old=item_title(row);
            let original=localization::canonical(&old);
            let _:()=msg_send![row,setTitle:nsstr(localization::tr(original))];
            let sub:id=msg_send![row,submenu];if sub!=nil{walk(sub);}
        }
    }
    let _pool=crate::macos_runtime::AutoreleasePool::new();
    unsafe {let menu=STATUS_MENU.load(Ordering::SeqCst) as id;if menu!=nil{walk(menu);let title:id=msg_send![menu,itemAtIndex:0usize];let _:()=msg_send![title,setTitle:nsstr(&format!("{} v{}",localization::tr("BeeK 划词翻译"),crate::update::CURRENT_VERSION))];}}
    set_translation_engine(cfg.translation_engine);
    refresh_language_menus(cfg);
}

// ---------- 动作实现：菜单项（objc target）与 gpui action 共用同一份逻辑 ----------

/// 切换「在 Dock 中显示」，返回切换后的值。
pub fn flip_show_in_dock() -> bool {
    let show = !config::load().show_in_dock;
    set_dock_visible(show);
    // 读-改-写：不能整份覆盖，否则会把 providers 里配好的 key 抹掉
    config::update(|c| c.show_in_dock = show);
    show
}

pub fn flip_copy_to_popup() -> bool {
    let on = !config::load().copy_to_popup;
    config::update(|c| c.copy_to_popup = on);
    eprintln!("[beek] 复制即弹按钮：{}", if on { "开" } else { "关" });
    on
}

pub fn flip_auto_update() -> bool {
    let on = !config::load().auto_update;
    config::update(|c| c.auto_update = on);
    eprintln!("[beek] 自动检查更新：{}", if on { "开" } else { "关" });
    on
}

pub fn flip_clipboard_fallback() -> bool {
    let on = !config::load().clipboard_fallback;
    config::update(|c| c.clipboard_fallback = on);
    eprintln!("[beek] 剪贴板兜底取词：{}", if on { "开" } else { "关" });
    on
}

/// 直接打开「辅助功能」授权面板，方便用户勾选 BeeK
pub fn open_accessibility_panel() {
    // 用 spawn 不用 status：这个函数会被 gpui 的菜单动作调用，而那时 gpui 正持有
    // 整份 App 的可变借用（App::dispatch_action）。等子进程退出会把借用占住几十毫秒，
    // 这期间任何系统通知（切输入源、改激活策略）打进来，gpui 的观察者借用失败就会 panic。
    let _ = std::process::Command::new("open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
        .spawn();
}

/// 仅用于已拒绝请求后的系统设置跳转；首次授权由 automation 模块主动请求。
pub fn open_automation_panel() {
    let _ = std::process::Command::new("open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Automation")
        .spawn();
}

/// 打开 README 的「获取 API Key」章节（纯跳转，不需要经过主循环）
pub fn open_readme_key_url() {
    crate::update::open_url(crate::update::README_KEY_URL);
}

/// 重启：KeepAlive=true，正常退出会被 launchd 立刻重新拉起（用于让辅助功能授权生效）
pub fn restart_now() -> ! {
    std::process::exit(0)
}

/// 退出：服务由 launchd KeepAlive 托管，先 bootout 再退出，避免被立即重启。
pub fn quit_now() -> ! {
    // 1) 有暂存的更新就先静默装上（不重新拉起）：下次启动就是新版本
    if let Some(staged) = crate::update::staged() {
        match crate::update::install_script_ex(
            std::path::Path::new(&staged.app),
            &staged.version,
            false,
        ) {
            Ok(script) => {
                if let Err(e) = crate::update::run_script(&script) {
                    eprintln!("[beek] 退出时安装更新失败：{}", e);
                } else {
                    eprintln!("[beek] 退出：已安排静默安装 v{}", staged.version);
                }
            }
            Err(e) => eprintln!("[beek] 生成安装脚本失败：{}", e),
        }
    }

    // 2) 卸载 LaunchAgent —— 必须确认成功，否则 KeepAlive 会把它立刻拉起来，
    //    用户看到的就是「点了退出还有进程在跑」
    let label = "com.kaisersong.beek";
    let out = std::process::Command::new("launchctl")
        .args(["bootout", &format!("gui/{}/{}", unsafe { libc_getuid() }, label)])
        .output();
    match out {
        Ok(o) if o.status.success() => eprintln!("[beek] 退出：LaunchAgent 已卸载（{}）", label),
        Ok(o) => eprintln!(
            "[beek] ⚠️ launchctl bootout 失败（{}）：{}",
            o.status,
            String::from_utf8_lossy(&o.stderr).trim()
        ),
        Err(e) => eprintln!("[beek] ⚠️ 调 launchctl 失败：{}", e),
    }

    // 3) 删掉 LaunchAgent plist：菜单里写的是「退出进程，同时移除 LaunchAgent」，
    //    只 bootout 的话下次登录它还会自己回来
    let plist = format!(
        "{}/Library/LaunchAgents/{}.plist",
        std::env::var("HOME").unwrap_or_default(),
        label
    );
    match std::fs::remove_file(&plist) {
        Ok(_) => eprintln!("[beek] 退出：已移除 {}", plist),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => eprintln!("[beek] ⚠️ 移除 plist 失败：{}", e),
    }

    std::process::exit(0)
}

/// 当前 uid（避免为此引入 libc 依赖）
unsafe fn libc_getuid() -> u32 {
    extern "C" {
        fn getuid() -> u32;
    }
    getuid()
}

// ---------- 菜单项挂的 objc target ----------

extern "C" fn toggle_dock(_this: &Object, _sel: Sel, sender: id) {
    let on = flip_show_in_dock();
    unsafe {
        let _: () = msg_send![sender, setState: if on { 1i64 } else { 0i64 }];
    }
}

extern "C" fn open_accessibility_settings(_this: &Object, _sel: Sel, _sender: id) {
    open_accessibility_panel();
}

extern "C" fn open_automation_settings(_this: &Object, _sel: Sel, _sender: id) {
    send_event(crate::UiEvent::OpenAutomationSettings);
}

extern "C" fn toggle_copy_to_popup(_this: &Object, _sel: Sel, sender: id) {
    let on = flip_copy_to_popup();
    unsafe {
        let _: () = msg_send![sender, setState: if on { 1i64 } else { 0i64 }];
    }
}

extern "C" fn toggle_auto_update(_this: &Object, _sel: Sel, sender: id) {
    let on = flip_auto_update();
    unsafe {
        let _: () = msg_send![sender, setState: if on { 1i64 } else { 0i64 }];
    }
}

extern "C" fn toggle_clipboard_fallback(_this: &Object, _sel: Sel, sender: id) {
    let on = flip_clipboard_fallback();
    unsafe {
        let _: () = msg_send![sender, setState: if on { 1i64 } else { 0i64 }];
    }
}

extern "C" fn open_onboarding(_this:&Object,_sel:Sel,_sender:id) { send_event(crate::UiEvent::OpenOnboarding); }
extern "C" fn screenshot_translate(_this:&Object,_sel:Sel,_sender:id) { send_event(crate::UiEvent::ScreenshotTranslate); }
extern "C" fn screenshot_shortcut(_this:&Object,_sel:Sel,_sender:id) { send_event(crate::UiEvent::ScreenshotShortcutSettings); }

extern "C" fn open_translation_settings(_this: &Object, _sel: Sel, _sender: id) {
    send_event(crate::UiEvent::OpenTranslationSettings);
}

pub fn set_translation_engine(engine: crate::config::Engine) {
    if !is_main_thread() { return; }
    unsafe {
        let item = ENGINE_SETTINGS_ITEM.load(Ordering::SeqCst) as id;
        if item == nil { return; }
        let title = nsstr(&format!("{}{}…",localization::tr("翻译服务："),localization::tr(engine.label())));
        let _: () = msg_send![item, setTitle: title];
    }
}

extern "C" fn open_cache_settings(_this: &Object, _sel: Sel, _sender: id) {
    send_event(crate::UiEvent::OpenCacheSettings);
}

extern "C" fn open_readme_key(_this: &Object, _sel: Sel, _sender: id) {
    open_readme_key_url();
}

extern "C" fn check_update(_this: &Object, _sel: Sel, _sender: id) {
    send_event(crate::UiEvent::CheckUpdate);
}

extern "C" fn open_about(_this: &Object, _sel: Sel, _sender: id) {
    send_event(crate::UiEvent::OpenAbout);
}

extern "C" fn restart_app(_this: &Object, _sel: Sel, _sender: id) {
    restart_now();
}

extern "C" fn quit_app(_this: &Object, _sel: Sel, _sender: id) {
    quit_now();
}

/// 状态项与其菜单的地址，供「程序化弹出菜单」使用（Dock 图标被点/重新打开时）。
static STATUS_ITEM: AtomicUsize = AtomicUsize::new(0);
static HANDLER: AtomicUsize = AtomicUsize::new(0);
/// 「检查更新…」菜单项地址：后台下载完成后改成「更新到 vX（退出后生效）」
static CHECK_ITEM: AtomicUsize = AtomicUsize::new(0);
static STATUS_MENU: AtomicUsize = AtomicUsize::new(0);

/// 在主线程「稍后」执行的回调（reopen 专用）。
///
/// 为什么要绕这一下：`Application::on_reopen` 的回调是**在 gpui 持有整份 App 可变
/// 借用的情况下**被调用的（gpui 的实现就是 `callback(&mut app.borrow_mut())`），
/// 而弹菜单是个**模态循环**，会一直占着这份借用不放。这期间 AppKit 一旦发通知
/// （点 Dock 图标会激活 app，紧接着就是「输入源变了」通知），gpui 自己的观察者就要
/// 再借一次 → `RefCell already borrowed` → panic → abort → KeepAlive 下拉起来再崩。
/// 实测：这么写的版本点一次 Dock 图标崩一次。
/// 用 performSelectorOnMainThread（waitUntilDone=NO）把它丢到下一次主循环，
/// reopen 回调立刻返回、借用立刻释放，菜单在下一轮 runloop 里弹。
/// 菜单打开/关闭：这段时间我们的界面就在最前面，AX 轮询必须停手
/// （问自己会和主线程的布局刷新抢 NSViewHierarchyLock，见 ax::set_self_ui_front）
extern "C" fn menu_will_open(_this: &Object, _sel: Sel, _menu: id) {
    crate::ax::set_self_ui_front(true);
}

extern "C" fn menu_did_close(_this: &Object, _sel: Sel, _menu: id) {
    crate::ax::set_self_ui_front(false);
}

/// 诊断用：在主线程上结束当前模态会话（等价于点对话框的按钮）。
/// 用途：验证「对话框关掉之后」的状态 —— 那时 app 可能还在最前面，
/// 而 AX 轮询问到自己会死锁（见 ax::set_self_ui_front）。
extern "C" fn stop_modal_action(_this: &Object, _sel: Sel, _sender: id) {
    unsafe {
        let app: id = msg_send![class!(NSApplication), sharedApplication];
        let _: () = msg_send![app, stopModalWithCode: 1000i64];
    }
}

/// 稍后在主线程结束模态会话（后台线程不能直接碰 AppKit）
pub fn stop_modal_async(delay: std::time::Duration) {
    let handler_addr = HANDLER.load(Ordering::SeqCst);
    std::thread::spawn(move || {
        std::thread::sleep(delay);
        unsafe {
            let handler = handler_addr as id;
            if handler == nil {
                return;
            }
            let _: () = msg_send![handler,
                performSelectorOnMainThread: sel!(stopModalOnMain:)
                withObject: nil
                waitUntilDone: false];
        }
    });
}

extern "C" fn popup_menu_action(_this: &Object, _sel: Sel, _sender: id) {
    // 先记日志再弹：popup_status_menu 是模态循环，要等菜单关掉才返回，
    // 日志写在后面的话「菜单还开着」这段时间里完全没有痕迹（排查时会被误导）。
    eprintln!("[beek] 点 Dock 图标（重新打开）→ 弹出菜单栏菜单（模态，关掉后继续）");
    let shown = popup_status_menu();
    eprintln!("[beek] 菜单已关闭（弹出{}）", if shown { "成功" } else { "失败" });
}

/// 退出用的 selector（由 performSelectorOnMainThread 调用）
extern "C" fn quit_on_main_action(_this: &Object, _sel: Sel, _sender: id) {
    quit_now();
}

/// 异步退出：`quit_now` 要跑 `launchctl bootout`（子进程，可能上百毫秒），
/// 直接在 gpui 的菜单动作里做会把 App 借用占住那么久，风险同上。
/// 丢到下一次主循环执行，回调立刻返回。
pub fn quit_async() {
    unsafe {
        let handler = HANDLER.load(Ordering::SeqCst) as id;
        if handler == nil {
            quit_now(); // 极端情况：handler 还没建好，退回同步退出
            return;
        }
        let _: () = msg_send![handler,
            performSelectorOnMainThread: sel!(quitOnMain:)
            withObject: nil
            waitUntilDone: false];
    }
}

/// 异步弹出状态项菜单（见 popup_menu_action 的说明，不能同步弹）
pub fn popup_status_menu_async() {
    unsafe {
        let handler = HANDLER.load(Ordering::SeqCst) as id;
        if handler == nil {
            eprintln!("[beek] ⚠️ 菜单 handler 还没建好，Dock 点击被忽略");
            return;
        }
        let _: () = msg_send![handler,
            performSelectorOnMainThread: sel!(popupStatusMenu:)
            withObject: nil
            waitUntilDone: false];
    }
}

/// 后台把更新下载好了：把菜单里的「检查更新…」改成提示语，用户一眼能看到
pub fn set_update_hint(text: &str) {
    unsafe {
        let item = CHECK_ITEM.load(Ordering::SeqCst) as id;
        if item == nil {
            return;
        }
        let _: () = msg_send![item, setTitle: nsstr(text)];
    }
}

/// End tracking before presenting an asynchronous result window. A result can
/// arrive after the user has reopened the status menu during a network request.
pub fn close_status_menu() {
    unsafe {
        let menu = STATUS_MENU.load(Ordering::SeqCst) as id;
        if menu != nil { let _: () = msg_send![menu, cancelTracking]; }
    }
}

pub fn update_menu_state() -> (usize, usize) {
    unsafe fn count(menu: id, depth: usize) -> (usize, usize) {
        if menu == nil || depth > 4 { return (0, 0); }
        let _: () = msg_send![menu, update];
        let n: usize = msg_send![menu, numberOfItems];
        let (mut enabled, mut disabled) = (0, 0);
        for index in 0..n.min(128) {
            let item: id = msg_send![menu, itemAtIndex:index];
            let target: id = msg_send![item, target];
            let submenu: id = msg_send![item, submenu];
            if target != nil || submenu != nil {
                let active: i8 = msg_send![item, isEnabled];
                if active != 0 { enabled += 1; } else { disabled += 1; }
            }
            let nested = count(submenu, depth + 1);
            enabled += nested.0; disabled += nested.1;
        }
        (enabled, disabled)
    }
    unsafe { count(STATUS_MENU.load(Ordering::SeqCst) as id, 0) }
}

/// Read the real AppKit-validated parents and leaves, including containers
/// without action targets. No settings are written by this diagnostic.
pub fn language_menu_state() -> serde_json::Value {
    let _pool = crate::macos_runtime::AutoreleasePool::new();
    unsafe fn read(address: usize) -> serde_json::Value {
        let item = address as id;
        assert!(item != nil);
        let enabled: i8 = msg_send![item, isEnabled];
        let menu: id = msg_send![item, submenu];
        let _: () = msg_send![menu, update];
        let n: usize = msg_send![menu, numberOfItems];
        let mut selected = vec![];
        let mut selectable = 0;
        for i in 0..n {
            let row: id = msg_send![menu, itemAtIndex:i];
            let active: i8 = msg_send![row, isEnabled];
            let target: id = msg_send![row, target];
            let action: Sel = msg_send![row, action];
            let responds: i8 = msg_send![target, respondsToSelector:action];
            let tag: usize = msg_send![row, tag];
            let state: i64 = msg_send![row, state];
            if active != 0 && responds != 0 && tag == i { selectable += 1; }
            if state == 1 { selected.push(i); }
        }
        serde_json::json!({"enabled":enabled != 0,"choices":n,"selectable":selectable,"selected":selected,"title":item_title(item)})
    }
    let _ = update_menu_state();
    unsafe { serde_json::json!({"target":read(TARGET_ITEM.load(Ordering::SeqCst)),"ui":read(UI_LANGUAGE_ITEM.load(Ordering::SeqCst))}) }
}

pub fn diagnostic_language_menu_roundtrip() -> Vec<serde_json::Value> {
    let mut original = crate::config::load();
    if std::env::var("BEEK_UPDATE_UI_LANGUAGE").as_deref() == Ok("en") {
        original.ui_language = UiLanguage::English;
    }
    let mut cfg = original.clone();
    let mut records = vec![];
    for (ui_index, language) in UiLanguage::ALL.iter().enumerate() {
        cfg.ui_language = *language;
        configure_ui_language(*language);
        for (target_index, target) in TargetLanguage::ALL.iter().enumerate() {
            cfg.translation_target = *target;
            refresh_ui_language(&cfg);
            let state = language_menu_state();
            for (key, choices, selected) in [("target", TargetLanguage::ALL.len(), target_index), ("ui", UiLanguage::ALL.len(), ui_index)] {
                assert_eq!(state[key]["enabled"], true, "{key} submenu disabled");
                assert_eq!(state[key]["choices"], choices);
                assert_eq!(state[key]["selectable"], choices);
                assert_eq!(state[key]["selected"], serde_json::json!([selected]));
            }
            assert_eq!(state["target"]["title"], format!("{}{}", localization::tr("翻译为："), localization::tr(target.label())));
            assert_eq!(state["ui"]["title"], format!("{}{}", localization::tr("界面语言："), localization::tr(language.label())));
            unsafe {
                let menu = STATUS_MENU.load(Ordering::SeqCst) as id;
                let header: id = msg_send![menu, itemAtIndex:0usize];
                let enabled: i8 = msg_send![header, isEnabled];
                assert_eq!(enabled, 0, "version header must remain disabled");
            }
            records.push(state);
        }
    }
    configure_ui_language(original.ui_language);
    refresh_ui_language(&original);
    records
}

/// 弹出状态项菜单（等价于用鼠标点菜单栏图标）。
///
/// 用途：这个 app 没有任何窗口，所以点 Dock 图标时 macOS 发的是「重新打开」
/// （applicationShouldHandleReopen）；不处理的话用户看起来就是「点了没反应」。
pub fn popup_status_menu() -> bool {
    unsafe {
        let item = STATUS_ITEM.load(Ordering::SeqCst) as id;
        let menu = STATUS_MENU.load(Ordering::SeqCst) as id;
        if item == nil || menu == nil {
            return false;
        }
        // popUpStatusItemMenu: 虽然被标记为 deprecated，但仍是程序化弹出状态项菜单的做法。
        // 先问 respondsToSelector:：对着不响应的对象发消息会直接把进程打崩
        // （而这段代码只在用户点 Dock 图标时跑，崩在那里很难排查）。
        let sel_pop = sel!(popUpStatusItemMenu:);
        let responds: i8 = msg_send![item, respondsToSelector: sel_pop];
        if responds == 0 {
            eprintln!("[beek] ⚠️ 状态项不支持 popUpStatusItemMenu:，无法弹出菜单");
            return false;
        }
        let _: () = msg_send![item, popUpStatusItemMenu: menu];
        true
    }
}

/// 给 gpui 建好的菜单栏补一个「编辑」菜单。
///
/// 为什么这一项不用 gpui 的菜单模型：gpui 的 delegate 自己实现了 copy:/paste:，
/// 用 gpui 的 os_action 建出来的项，点下去是发给 delegate（再派发成 gpui action），
/// **不会**走到文本框 —— 也就是「设置 API Key」里的输入框按 ⌘V 没反应。
/// 这里手搓的项 target 为空，动作沿响应链走，第一响应者（field editor）才收得到，
/// ⌘X / ⌘C / ⌘V / ⌘A 才是正常的。
pub fn install_edit_menu() {
    let _pool=crate::macos_runtime::AutoreleasePool::new();
    unsafe {
        let app: id = msg_send![class!(NSApplication), sharedApplication];
        let main: id = msg_send![app, mainMenu];
        if main == nil {
            eprintln!("[beek] ⚠️ 主菜单还不存在，编辑菜单没装上");
            return;
        }
        let count: usize = msg_send![main, numberOfItems];
        for i in 0..count {
            let it: id = msg_send![main, itemAtIndex: i];
            if item_title(it) == localization::tr("编辑") {
                return; // 已经装过（gpui 重建主菜单后我们会再调一次）
            }
        }

        let item_alloc: id = msg_send![class!(NSMenuItem), alloc];
        let item: id = msg_send![item_alloc, init];
        let sub_alloc: id = msg_send![class!(NSMenu), alloc];
        let sub: id = msg_send![sub_alloc, init];
        // 标题两边都要写：父项没有标题时，菜单栏会把它显示成类名（NSMenuItem）
        let _: () = msg_send![sub, setTitle: nsstr("编辑")];
        let _: () = msg_send![item, setTitle: nsstr("编辑")];
        for (title,action,key) in [("剪切",sel!(cut:),"x"),("复制",sel!(copy:),"c"),("粘贴",sel!(paste:),"v"),("全选",sel!(selectAll:),"a")] {
            let row=add_item(sub,title,action,key,nil);let _:()=msg_send![row,release];
        }
        let _: () = msg_send![item, setSubmenu: sub];
        let _: () = msg_send![main, addItem: item];
        let _:()=msg_send![sub,release];let _:()=msg_send![item,release];
        eprintln!("[beek] 编辑菜单已挂上（target 为空 → 走响应链，对话框输入框的 ⌘X/⌘C/⌘V/⌘A 可用）");
    }
}

/// 取证：打印 NSApp 的主菜单，以及问 gpui 的 delegate 要一份 Dock 菜单。
/// Dock 菜单在 macOS 上就是通过 `applicationDockMenu:` 这个委托方法要的，
/// 所以这里不看我们设了什么，而是看 delegate 实际返回什么。
pub fn dump_app_menus() {
    unsafe {
        let app: id = msg_send![class!(NSApplication), sharedApplication];
        let main: id = msg_send![app, mainMenu];
        dump_menu_desc("主菜单", main);

        let delegate: id = msg_send![app, delegate];
        if delegate == nil {
            eprintln!("[beek] NSApp.delegate 为空，Dock 菜单无从谈起");
            return;
        }
        let sel_dock = sel!(applicationDockMenu:);
        let responds: i8 = msg_send![delegate, respondsToSelector: sel_dock];
        if responds == 0 {
            eprintln!("[beek] delegate 没实现 applicationDockMenu:（Dock 右键会退回系统默认菜单）");
            return;
        }
        let dock: id = msg_send![delegate, applicationDockMenu: app];
        dump_menu_desc("Dock 右键（delegate 实际返回的）", dock);

        // 点 Dock 图标要弹菜单，先确认这条消息系统认（不认就只记日志，别崩）
        let item = STATUS_ITEM.load(Ordering::SeqCst) as id;
        if item != nil {
            let responds: i8 = msg_send![item, respondsToSelector: sel!(popUpStatusItemMenu:)];
            eprintln!(
                "[beek] 点 Dock 图标弹菜单：状态项支持 popUpStatusItemMenu: = {}",
                responds != 0
            );
        }
    }
}

/// 创建菜单栏状态图标和菜单。handler/status item 由系统持有，永不释放。

// ---------- 菜单构造：状态项 / Dock 右键 / 主菜单共用 ----------

unsafe fn item_title(item: id) -> String {
    let t: id = msg_send![item, title];
    if t == nil {
        return String::new();
    }
    let ptr: *const std::os::raw::c_char = msg_send![t, UTF8String];
    if ptr.is_null() {
        String::new()
    } else {
        std::ffi::CStr::from_ptr(ptr).to_string_lossy().into_owned()
    }
}

/// 打印一个菜单有哪些项（含子菜单里的项）。取证用。
pub fn dump_menu_desc(tag: &str, menu: id) {
    unsafe {
        if menu == nil {
            eprintln!("[beek] {} 菜单：未创建", tag);
            return;
        }
        let count: usize = msg_send![menu, numberOfItems];
        eprintln!("[beek] {} 菜单共 {} 项：", tag, count);
        for i in 0..count {
            let mi: id = msg_send![menu, itemAtIndex: i];
            let title = item_title(mi);
            let sub: id = msg_send![mi, submenu];
            if sub == nil {
                eprintln!("[beek]   [{}] 「{}」", i, title);
            } else {
                let n: usize = msg_send![sub, numberOfItems];
                let mut names: Vec<String> = Vec::new();
                for j in 0..n {
                    let sj: id = msg_send![sub, itemAtIndex: j];
                    let st = item_title(sj);
                    names.push(if st.is_empty() { "—（分隔线）".to_string() } else { st });
                }
                eprintln!(
                    "[beek]   [{}] 「{}」→ {} 项：{}",
                    i,
                    title,
                    n,
                    names.join(" / ")
                );
            }
        }
    }
}

/// 往菜单里挂一项。target 传 nil 表示走响应链：隐藏窗口、剪切复制粘贴、全选
/// 这类标准动作由 AppKit 自己处理，不需要我们实现。
unsafe fn add_item(menu: id, title: &str, action: Sel, key: &str, target: id) -> id {
    let alloc: id = msg_send![class!(NSMenuItem), alloc];
    let mi: id = msg_send![alloc,
        initWithTitle: nsstr(title)
        action: action
        keyEquivalent: nsstr(key)];
    if target != nil {
        let _: () = msg_send![mi, setTarget: target];
    }
    let _: () = msg_send![menu, addItem: mi];
    mi
}

unsafe fn add_separator(menu: id) {
    let sep: id = msg_send![class!(NSMenuItem), separatorItem];
    let _: () = msg_send![menu, addItem: sep];
}

/// 建一套 BeeK 的动作菜单，返回（菜单, 「在 Dock 中显示」那一项）。
unsafe fn build_menu(cfg: &Config, handler: id, screenshot_shortcut: Option<&str>) -> (id, id) {
    let menu_alloc: id = msg_send![class!(NSMenu), alloc];
    let menu: id = msg_send![menu_alloc, init];
    // 自己的 delegate：只为拿到「菜单开着」的时机，好让 AX 轮询停手
    let _: () = msg_send![menu, setDelegate: handler];

    // 第一项只显示版本，不可点
    let title = add_item(
        menu,
        &format!("{} v{}",localization::tr("BeeK 划词翻译"), crate::update::CURRENT_VERSION),
        sel!(noop:),
        "",
        nil,
    );
    let _: () = msg_send![title, setEnabled: false];

    let screenshot = add_item(menu, &screenshot_title(screenshot_shortcut), sel!(screenshotTranslate:), "", handler);
    SCREENSHOT_ITEM.store(screenshot as usize, Ordering::SeqCst);
    let _: () = msg_send![screenshot, release];
    add_item(menu, "截图快捷键…", sel!(screenshotShortcut:), "", handler);
    add_item(menu, "开启取词权限（辅助功能）…", sel!(openAccessibilitySettings:), "", handler);
    add_item(
        menu,
        "开启自动化授权（控制浏览器）…",
        sel!(openAutomationSettings:),
        "",
        handler,
    );

    let toggle = add_item(menu, "在 Dock 中显示", sel!(toggleDock:), "", handler);
    let _: () = msg_send![toggle, setState: if cfg.show_in_dock { 1i64 } else { 0i64 }];

    // 复制即弹按钮：你自己按 ⌘C 时在鼠标旁弹小蜜蜂（不合成输入、不依赖 AX，最可靠）
    let c2p = add_item(menu, "复制即弹按钮（自己按 ⌘C）", sel!(toggleCopyToPopup:), "", handler);
    let _: () = msg_send![c2p, setState: if cfg.copy_to_popup { 1i64 } else { 0i64 }];

    // 剪贴板兜底：AX 取不到选区时，模拟一次 ⌘C 读剪贴板（Safari/Muse/Grok Bot 这类应用必须开）
    let clip = add_item(menu, "剪贴板兜底取词", sel!(toggleClipboardFallback:), "", handler);
    let _: () = msg_send![clip, setState: if cfg.clipboard_fallback { 1i64 } else { 0i64 }];

    // 自动检查更新：后台下载，退出时静默安装（不打断用户）
    let auto = add_item(menu, "自动检查更新", sel!(toggleAutoUpdate:), "", handler);
    let _: () = msg_send![auto, setState: if cfg.auto_update { 1i64 } else { 0i64 }];

    add_separator(menu);

    add_item(menu,"使用引导…",sel!(openOnboarding:),"",handler);
    let engine_item = add_item(menu, &format!("{}{}…",localization::tr("翻译服务："),localization::tr(cfg.translation_engine.label())), sel!(openTranslationSettings:), "", handler);
    ENGINE_SETTINGS_ITEM.store(engine_item as usize, Ordering::SeqCst);
    let _: () = msg_send![engine_item, release]; // NSMenu retains it; the global is borrowed.
    // Submenu containers have no action. An unresolved noop: causes AppKit's
    // automatic validation to disable the parent and all of its children.
    let target=add_item(menu,"翻译为：",Sel::from_ptr(std::ptr::null()),"",nil);
    let submenu:id=msg_send![class!(NSMenu),new];
    for (i,language) in TargetLanguage::ALL.iter().enumerate(){
        let row=add_item(submenu,language.label(),sel!(chooseTarget:),"",handler);
        let _:()=msg_send![row,setTag:i];let _:()=msg_send![row,release];
    }
    let _:()=msg_send![target,setSubmenu:submenu];let _:()=msg_send![submenu,release];
    TARGET_ITEM.store(target as usize,Ordering::SeqCst);let _:()=msg_send![target,release];
    let ui=add_item(menu,"界面语言：",Sel::from_ptr(std::ptr::null()),"",nil);
    let submenu:id=msg_send![class!(NSMenu),new];
    for (i,language) in UiLanguage::ALL.iter().enumerate(){
        let row=add_item(submenu,language.label(),sel!(chooseUiLanguage:),"",handler);
        let _:()=msg_send![row,setTag:i];let _:()=msg_send![row,release];
    }
    let _:()=msg_send![ui,setSubmenu:submenu];let _:()=msg_send![submenu,release];
    UI_LANGUAGE_ITEM.store(ui as usize,Ordering::SeqCst);let _:()=msg_send![ui,release];
    add_item(menu, "翻译缓存设置…", sel!(openCacheSettings:), "", handler);

    // 「如何获取 API Key…」：带一个圆圈 i 图标，点开 README 对应章节
    let help = add_item(menu, "如何获取 API Key…", sel!(openReadmeKey:), "", handler);
    let png = icons::CIRCLE_I_PNG;
    let data: id = msg_send![class!(NSData),
        dataWithBytes: png.as_ptr() as *const std::os::raw::c_void
        length: png.len() as NSUInteger];
    let img_alloc: id = msg_send![class!(NSImage), alloc];
    let circle: id = msg_send![img_alloc, initWithData: data];
    if circle == nil {
        eprintln!("[beek] ⚠️ 圆圈 i 图标解码失败，菜单项将没有图标");
    } else {
        let sz = NSSize::new(icons::MENU_ICON_PT, icons::MENU_ICON_PT);
        let _: () = msg_send![circle, setSize: sz];
        // template：交给 AppKit 按菜单明暗自动反色
        let _: () = msg_send![circle, setTemplate: YES];
        let _: () = msg_send![help, setImage: circle];
    }

    add_separator(menu);
    let check_item = add_item(menu, "检查更新…", sel!(checkUpdate:), "", handler);
    CHECK_ITEM.store(check_item as usize, Ordering::SeqCst);
    add_item(menu, "关于 BeeK", sel!(openAbout:), "", handler);
    add_separator(menu);
    add_item(menu, "重新启动 BeeK", sel!(restartApp:), "", handler);
    add_item(menu, "退出 BeeK", sel!(quitApp:), "q", handler);

    (menu, toggle)
}

pub fn setup_status_item(cfg: &Config, shortcut_label: Option<&str>) {
    unsafe {
        let superclass = Class::get("NSObject").unwrap();
        let mut decl = ClassDecl::new("BeeKMenuHandler", superclass).unwrap();
        decl.add_method(sel!(screenshotTranslate:),screenshot_translate as extern "C" fn(&Object,Sel,id));
        decl.add_method(sel!(screenshotShortcut:),screenshot_shortcut as extern "C" fn(&Object,Sel,id));
        decl.add_method(sel!(toggleDock:), toggle_dock as extern "C" fn(&Object, Sel, id));
        decl.add_method(sel!(openAccessibilitySettings:), open_accessibility_settings as extern "C" fn(&Object, Sel, id));
        decl.add_method(sel!(openAutomationSettings:), open_automation_settings as extern "C" fn(&Object, Sel, id));
        decl.add_method(sel!(quitApp:), quit_app as extern "C" fn(&Object, Sel, id));
        decl.add_method(sel!(restartApp:), restart_app as extern "C" fn(&Object, Sel, id));
        decl.add_method(sel!(toggleClipboardFallback:), toggle_clipboard_fallback as extern "C" fn(&Object, Sel, id));
        decl.add_method(sel!(toggleAutoUpdate:), toggle_auto_update as extern "C" fn(&Object, Sel, id));
        decl.add_method(sel!(toggleCopyToPopup:), toggle_copy_to_popup as extern "C" fn(&Object, Sel, id));
        decl.add_method(sel!(openOnboarding:),open_onboarding as extern "C" fn(&Object,Sel,id));
        decl.add_method(sel!(openTranslationSettings:), open_translation_settings as extern "C" fn(&Object, Sel, id));
        decl.add_method(sel!(openCacheSettings:), open_cache_settings as extern "C" fn(&Object, Sel, id));
        decl.add_method(sel!(chooseTarget:),choose_target as extern "C" fn(&Object,Sel,id));
        decl.add_method(sel!(chooseUiLanguage:),choose_ui_language as extern "C" fn(&Object,Sel,id));
        decl.add_method(sel!(openReadmeKey:), open_readme_key as extern "C" fn(&Object, Sel, id));
        decl.add_method(sel!(checkUpdate:), check_update as extern "C" fn(&Object, Sel, id));
        decl.add_method(sel!(openAbout:), open_about as extern "C" fn(&Object, Sel, id));
        // Dock 图标点击（reopen）走这一条：必须是能「稍后执行」的 selector 方法
        decl.add_method(sel!(popupStatusMenu:), popup_menu_action as extern "C" fn(&Object, Sel, id));
        decl.add_method(sel!(quitOnMain:), quit_on_main_action as extern "C" fn(&Object, Sel, id));
        decl.add_method(sel!(menuWillOpen:), menu_will_open as extern "C" fn(&Object, Sel, id));
        decl.add_method(sel!(stopModalOnMain:), stop_modal_action as extern "C" fn(&Object, Sel, id));
        decl.add_method(sel!(menuDidClose:), menu_did_close as extern "C" fn(&Object, Sel, id));
        let cls = decl.register();
        let handler: id = msg_send![cls, new];

        let status_bar: id = msg_send![class!(NSStatusBar), systemStatusBar];
        let item: id = msg_send![status_bar, statusItemWithLength: -1.0f64];
        // NSStatusBar 返回的对象可能被自动释放，显式 retain 保证菜单栏图标常驻。
        let _: id = msg_send![item, retain];
        let button: id = msg_send![item, button];
        // 菜单栏图标：内嵌的 36px @2x template 图（纯黑 + alpha），
        // setTemplate 之后 AppKit 会按菜单栏明暗自动反色，无需两套素材。
        let png = icons::MENUBAR_TEMPLATE_PNG;
        let data: id = msg_send![class!(NSData),
            dataWithBytes: png.as_ptr() as *const std::os::raw::c_void
            length: png.len() as NSUInteger];
        let img_alloc: id = msg_send![class!(NSImage), alloc];
        let img: id = msg_send![img_alloc, initWithData: data];
        if img == nil {
            eprintln!("[beek] ⚠️ 菜单栏图标解码失败，回退为 emoji");
            let _: () = msg_send![button, setTitle: nsstr("🐝")];
        } else {
            let sz = NSSize::new(
                icons::MENUBAR_ICON_PT as _,
                icons::MENUBAR_ICON_PT as _,
            );
            let _: () = msg_send![img, setSize: sz];
            let _: () = msg_send![img, setTemplate: YES];
            let _: () = msg_send![button, setImage: img];
            let _: () = msg_send![button, setImagePosition: 1i64]; // NSImageOnly
            let _: () = msg_send![button, setTitle: nsstr("")];
        }

        // 状态项自己的菜单（唯一手搓的一份，因为它不是「应用级菜单」，
        // gpui 的菜单 API 管不到菜单栏图标）。带勾选态和圆圈 i 图标，没法用 gpui 的模型表达。
        let (menu, toggle) = build_menu(cfg, handler, shortcut_label);
        let _: () = msg_send![item, setMenu: menu];
        TOGGLE_ITEM.store(toggle as usize, Ordering::SeqCst);
        HANDLER.store(handler as usize, Ordering::SeqCst);
        STATUS_ITEM.store(item as usize, Ordering::SeqCst);
        STATUS_MENU.store(menu as usize, Ordering::SeqCst);
        refresh_language_menus(cfg);

        // 应用级菜单（主菜单 / Dock 右键菜单）不在这里建：macOS 要 Dock 菜单是走
        // applicationDockMenu: 这个**委托方法**，而 delegate 是 gpui 自己实现的，
        // 我们手写挂在 NSApp.dockMenu 上的那份会被它挡住。改用 gpui 的
        // set_menus / set_dock_menu（见 main.rs 的 setup_app_menus）。
        dump_menu_desc("菜单栏图标菜单", menu);

        // 自检：状态栏按钮应挂在窗口上且可见，可用于确认菜单栏图标真的显示了
        let btn_window: id = msg_send![button, window];
        if btn_window == nil {
            eprintln!("[beek] ⚠️ 菜单栏图标创建失败：按钮未挂到状态栏窗口");
        } else {
            let frame: cocoa::foundation::NSRect = msg_send![btn_window, frame];
            let visible: i8 = msg_send![btn_window, isVisible];
            // 回读按钮实际持有的图像，确认 setImage 真的生效（不依赖肉眼）
            let shown_img: id = msg_send![button, image];
            let img_desc = if shown_img == nil {
                "无（已回退 emoji）".to_string()
            } else {
                let s: NSSize = msg_send![shown_img, size];
                let is_tpl: objc::runtime::BOOL = msg_send![shown_img, isTemplate];
                format!("{:.0}x{:.0}pt template={}", s.width, s.height, is_tpl)
            };
            let btn_title: id = msg_send![button, title];
            let title_ptr: *const std::os::raw::c_char = msg_send![btn_title, UTF8String];
            let title_s = if title_ptr.is_null() {
                String::new()
            } else {
                std::ffi::CStr::from_ptr(title_ptr).to_string_lossy().into_owned()
            };
            eprintln!(
                "[beek] 菜单栏图标已就绪：visible={} frame=({:.0}, {:.0}, {:.0}, {:.0}) 图像={} 标题={:?}",
                visible != 0,
                frame.origin.x,
                frame.origin.y,
                frame.size.width,
                frame.size.height,
                img_desc,
                title_s
            );

            // 状态栏布局是异步的，2 秒后再确认一次真实位置
            let addr = btn_window as usize;
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(2));
                let w = addr as id;
                unsafe {
                    let frame: cocoa::foundation::NSRect = msg_send![w, frame];
                    let visible: i8 = msg_send![w, isVisible];
                    eprintln!(
                        "[beek] 菜单栏图标（2s 后）：visible={} frame=({:.0}, {:.0}, {:.0}, {:.0})",
                        visible != 0,
                        frame.origin.x,
                        frame.origin.y,
                        frame.size.width,
                        frame.size.height
                    );
                }
            });
        }
    }
}
