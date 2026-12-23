//! 引擎：GlassDeck 进程的主循环与生命周期。
//!
//! 引擎**不知道任何具体皮肤的内容**，只遍历 [`crate::skins::SKINS`] 注册表：
//! 为每项 SkinSpec 建窗（窗口/消息由 [`crate::platform`] 管）、在数据变化时
//! 把 [`crate::layout::WidgetSnapshot`] 交给皮肤的 draw 函数（layered 走
//! [`crate::render`]，acrylic 走 [`crate::dcomp`]）、按皮肤 id 持久化位置
//! （[`crate::persist`]）。
//!
//! ## 主循环模型（与 Rainmeter 同款）
//! `MsgWaitForMultipleObjectsEx` 空闲阻塞、事件毫秒级唤醒，CPU≈0。前台/最小化
//! 事件钩子只置位（platform 层），z 带重排在这里做；Win+D 过渡期合并补贴一次。
//! 维护（2 秒一次）：重新锚定宿主、窗口丢失则重建。
//!
//! ## 层级模式（右键菜单**按卡**切换）
//! - desktop（默认）：卡片紧贴桌面之上、普通窗口之下；
//! - topmost：始终置顶（跳过桌面 z 带重排）。
//! 每张卡可各自选择（widget_pos.json 的 `card_z`，缺省跟随全局 `z_mode`）；
//! 前台/Win+D 事件只把 desktop 卡片重贴回桌面带，topmost 卡片保持压顶。
//!
//! ## 数据监视
//! 宿主写盘 → 本进程发现文件变化（mtime + 大小）→ 重绘。命令行 `--state`
//! 指定数据文件路径；框架不链接宿主代码，数据契约是纯 JSON（`layout` 模块）。

use std::collections::HashMap;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::RECT;

use crate::layout::WidgetSnapshot;
use crate::persist::{load_pos_store, save_pos, WidgetPosStore, ZMode};
use crate::platform;
use crate::render::{Card, Renderer};
use crate::skins::{self};
use crate::Backdrop;
use crate::Config;

/// 每张**可见**卡片的有效背景模式（皮肤索引 → layered/acrylic）。
type CardModes = HashMap<usize, Backdrop>;

/// 每张**可见**卡片的有效层级（皮肤索引 → desktop/topmost）。
type CardZModes = HashMap<usize, ZMode>;

/// 某张卡的有效背景：显式单卡偏好 > 全局默认。
fn card_mode(store: &WidgetPosStore, global: Backdrop, spec: &skins::SkinSpec) -> Backdrop {
    store.card_backdrop(spec.id).unwrap_or(global)
}

/// 某张卡的有效层级：显式单卡偏好 > 全局默认。
fn card_z_mode(store: &WidgetPosStore, default_z: ZMode, spec: &skins::SkinSpec) -> ZMode {
    store.card_z(spec.id).unwrap_or(default_z)
}

fn any_acrylic(modes: &CardModes) -> bool {
    modes.values().any(|m| *m == Backdrop::Acrylic)
}

/// 把卡片窗口句柄按层级分成两组。
fn split_z(cards: &[Card], z_modes: &CardZModes) -> (Vec<isize>, Vec<isize>) {
    let mut desktop = Vec::new();
    let mut topmost = Vec::new();
    for card in cards {
        let h = card.hwnd().0 as isize;
        if z_modes.get(&card.index()).copied() == Some(ZMode::Topmost) {
            topmost.push(h);
        } else {
            desktop.push(h);
        }
    }
    (desktop, topmost)
}

/// 按每卡层级应用 z 序：desktop 卡回桌面带，topmost 卡压顶。
fn apply_z(cards: &[Card], z_modes: &CardZModes, anchor: isize) {
    let (desktop, topmost) = split_z(cards, z_modes);
    let all: Vec<isize> = cards.iter().map(|c| c.hwnd().0 as isize).collect();
    platform::place_above_desktop(anchor, &desktop, &all);
    platform::place_topmost(&topmost);
}

/// 建一张卡的窗口 + 渲染目标（维护重建/恢复已退出组件共用）。
fn create_card_at(renderer: &Renderer, index: usize, store: &WidgetPosStore) -> Option<Card> {
    let spec = &skins::SKINS[index];
    let pos = store
        .positions
        .get(spec.id)
        .copied()
        .unwrap_or(spec.default_pos);
    // 尺寸/位置按皮肤定义（96dpi 逻辑）；窗口必须用物理像素创建——
    // 按目标点所在显示器的真实 DPI 换算。位置本身已是物理屏幕坐标
    // （v5 持久化语义）。
    let s = platform::scale_at(pos.0, pos.1);
    let (w_log, h_log) = spec.size;
    let (w, h) = ((w_log * s).round() as i32, (h_log * s).round() as i32);
    let hwnd = platform::create_card_window(index, spec.title, pos, w, h)?;
    match renderer.create_card(index, hwnd, w, h) {
        Some(c) => Some(c),
        None => {
            eprintln!("app: card {index} ({}) render target failed", spec.id);
            // 回收窗口，避免失败残留的顶层窗口干扰存活计数/维护重建。
            platform::destroy_window(hwnd);
            None
        }
    }
}

/// 为全部可见皮肤建卡片窗口 + 渲染目标（`hidden` 中的皮肤跳过）。
fn create_cards(
    renderer: &Renderer,
    store: &WidgetPosStore,
    global: Backdrop,
    hidden: &[String],
) -> (Vec<Card>, CardModes) {
    let mut cards: Vec<Card> = Vec::new();
    let mut modes: CardModes = HashMap::new();
    for (index, spec) in skins::SKINS.iter().enumerate() {
        if hidden.iter().any(|h| h == spec.id) {
            continue; // 用户单独退出的组件：不建窗
        }
        if let Some(card) = create_card_at(renderer, index, store) {
            modes.insert(index, card_mode(store, global, spec));
            cards.push(card);
        }
    }
    (cards, modes)
}

/// 引擎只做调度：皮肤自己决定画什么（`SkinSpec::draw`）。
fn render_all(renderer: &Renderer, cards: &[Card], snapshot: &WidgetSnapshot, modes: &CardModes) {
    for card in cards {
        let acrylic = modes.get(&card.index()).copied() == Some(Backdrop::Acrylic);
        render_card(renderer, card, snapshot, acrylic);
    }
}

/// 只重绘一张卡（拖动时亚克力取景变化用）。
fn render_card(renderer: &Renderer, card: &Card, snapshot: &WidgetSnapshot, acrylic: bool) {
    let spec = &skins::SKINS[card.index()];
    renderer.present(card, acrylic, |f| (spec.draw)(f, snapshot, spec.size));
}

// ================================================================ 独立进程入口

/// GlassDeck 进程入口：自己的单实例、渲染后端、窗口与数据监视循环。
pub fn run(cfg: &Config) {
    let _ = crate::CONFIG.set(cfg.clone());

    // 数据自抓线程（东财行情 + Open-Meteo 天气，Rainmeter 同款）。
    crate::feed::start();
    // 歌词：只读 SmtcReader 写出的 state.txt/lyrics.tsv，不额外起进程。
    crate::lyrics::start(cfg.data_dir.clone());

    // 新版本替代旧版本：先把旧版本组件进程（不同目录的 glassdeck.exe）
    // 优雅请退，再去拿单实例互斥体——旧实例握着互斥体时不先请走它，
    // 新版本会直接被单实例检查挡掉。
    platform::retire_legacy_instances();
    if !platform::acquire_single_instance() {
        return;
    }

    // 壁纸模糊底图：本进程有任意一张亚克力卡片时才抓（每卡开关）。
    let store = load_pos_store();
    // 游戏/高性能模式：存档偏好（默认开），命令行 --no-game-mode 可强制关闭。
    let mut game_mode = cfg.game_mode && store.game_mode();
    // 背景合成方式：右键菜单的选择（已落盘）> 命令行 --backdrop。
    // 环境变量 GLASSDECK_BACKDROP 可强制覆盖全局缺省（真机验证用，不落盘）；
    // 每张卡还可在右键菜单里单独覆盖（store.card_backdrop）。
    let global_backdrop = match std::env::var("GLASSDECK_BACKDROP").ok().as_deref() {
        Some("acrylic") => Backdrop::Acrylic,
        Some("layered") => Backdrop::Layered,
        _ => store.backdrop().unwrap_or(cfg.backdrop),
    };
    // 用户单独退出的组件（启动时不建窗）。
    let mut hidden_ids: Vec<String> = store.card_hidden.clone();
    // 渲染后端：集显默认 CPU 软件光栅（不创建 D3D 设备、不加载显卡驱动），
    // 独显默认 GPU；GLASSDECK_RENDER=gpu|software 可强制覆盖。
    let Some(renderer) = Renderer::new() else {
        eprintln!("app: renderer init failed");
        return;
    };
    eprintln!("app: render backend = {}", renderer.backend().name());
    unsafe {
        use windows::Win32::UI::HiDpi::{
            GetAwarenessFromDpiAwarenessContext, GetDpiForSystem, GetThreadDpiAwarenessContext,
        };
        eprintln!(
            "app: dpi awareness={:?} system_dpi={}",
            GetAwarenessFromDpiAwarenessContext(GetThreadDpiAwarenessContext()),
            GetDpiForSystem()
        );
    }
    if !platform::register_class() {
        eprintln!("app: class register failed");
        return;
    }
    platform::install_foreground_watch();
    let Some(anchor0) = platform::find_desktop_anchor() else {
        eprintln!("app: no desktop anchor (Progman) found");
        return;
    };
    let (mut cards, mut modes) = create_cards(&renderer, &store, global_backdrop, &hidden_ids);
    // 建窗期间若已经收到 WM_DPICHANGED（窗口落在混合缩放屏交界等），先把
    // 渲染目标改到建议尺寸，再进入首次绘制——避免首帧还是旧尺寸的裁切图。
    for (idx, (w, h)) in platform::take_dpi_resizes() {
        if let Some(card) = cards.iter_mut().find(|c| c.index() == idx) {
            card.resize(&renderer, w, h);
        }
    }
    crate::backdrop::set_enabled(any_acrylic(&modes));
    // 每卡层级（显式单卡偏好 > 全局缺省）；新建/恢复的卡也按此表定位。
    let default_z = store.z_mode();
    let mut z_modes: CardZModes = cards
        .iter()
        .map(|c| {
            let spec = &skins::SKINS[c.index()];
            (c.index(), card_z_mode(&store, default_z, spec))
        })
        .collect();
    if cards.is_empty() {
        eprintln!("app: no card created");
        return;
    }
    platform::set_ready();
    let mut anchor = anchor0;
    for card in &cards {
        unsafe {
            let h = card.hwnd();
            let mut rc = RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowRect(h, &mut rc);
            eprintln!(
                "app: card {} rect=({},{})-({},{}) dpi={}",
                skins::SKINS[card.index()].id,
                rc.left,
                rc.top,
                rc.right,
                rc.bottom,
                platform::window_dpi(h)
            );
        }
    }
    eprintln!("app: backdrop={:?} cards={}", global_backdrop, modes.len());

    // 初次数据：读当前数据文件；读不到就渲染空态（宿主还没起过）
    let mut snapshot = crate::layout::load_snapshot(&cfg.state_path).unwrap_or_default();
    render_all(&renderer, &cards, &snapshot, &modes);
    for card in &cards {
        platform::show_window(card.hwnd());
    }
    // 按每卡层级定位：topmost 卡压顶，desktop 卡贴回桌面之上
    apply_z(&cards, &z_modes, anchor);

    let mut last_stamp = state_stamp(&cfg.state_path);
    // 内容哈希：宿主会按固定节奏重写 state.json（LAN 组播自收 → 每 2 秒
    // 一次 save），mtime/大小变化不代表数据变化。只有**字节内容**变了才
    // 重新解析 + 重绘，否则空闲时每 2 秒全卡重绘会白烧一个核（验收实测
    // 25% → 目标 0）。
    let mut last_state_hash = state_hash(&cfg.state_path);
    let mut last_today = snapshot.today();
    let mut last_maint = Instant::now();
    // Win+D 过渡期只补一次重贴：MIN/FG 两个事件合并到同一个时间点，
    // 避免高频 SetWindowPos 造成的图标层重排/组件闪烁。
    let mut deferred_reband_at: Option<Instant> = None;
    let mut shell_transition_until: Option<Instant> = None;
    // 游戏/高性能模式：1 秒一次检测前台全屏应用。命中时隐藏**全部**卡片并
    // 在隐藏期间跳过渲染（软件光栅很贵），退出全屏再一次性重绘/恢复。
    let mut last_fullscreen_check = Instant::now();
    let mut fullscreen_hidden: Option<isize> = None;

    loop {
        // 泵消息：命中测试 / 拖动 / WM_MOVE / WM_CLOSE / 右键菜单 / WinEvent 回调
        platform::pump_messages();
        if platform::quit_requested() {
            break;
        }

        // 游戏/高性能模式：前台全屏应用（游戏/全屏视频）时隐藏**全部**卡片，
        // 停掉它们的软件光栅；退出全屏先重绘再显示，避免露出旧帧。
        if game_mode && last_fullscreen_check.elapsed() >= Duration::from_secs(1) {
            last_fullscreen_check = Instant::now();
            let next = platform::fullscreen_app_monitor();
            let was_hidden = fullscreen_hidden.is_some();
            let now_hidden = next.is_some();
            if now_hidden != was_hidden {
                // 先改状态：退出路径里的 render_all 要看到 None 才会真正绘制。
                fullscreen_hidden = if now_hidden { next } else { None };
                if now_hidden {
                    for card in &cards {
                        platform::hide_window(card.hwnd());
                    }
                } else {
                    render_all(&renderer, &cards, &snapshot, &modes);
                    for card in &cards {
                        platform::show_window(card.hwnd());
                    }
                    if let Some(new_anchor) = platform::find_desktop_anchor() {
                        anchor = new_anchor;
                    }
                    apply_z(&cards, &z_modes, anchor);
                }
            } else if now_hidden {
                fullscreen_hidden = next; // 换了一块全屏屏，卡片仍是隐藏的
            }
        }

        // 跨屏 DPI 变化：先按新物理尺寸重建渲染目标，再用新尺寸重绘。
        // 窗口位置保持不变（UpdateLayeredWindow 不传 pptDst）——拖动跨屏时
        // 这正是鼠标当前所在位置，避免用系统建议矩形把卡片挪一下、下一次
        // 鼠标移动又拉回来造成抖动。
        for (idx, (w, h)) in platform::take_dpi_resizes() {
            let Some(card) = cards.iter_mut().find(|c| c.index() == idx) else {
                continue;
            };
            card.resize(&renderer, w, h);
            let acrylic = modes.get(&idx).copied() == Some(Backdrop::Acrylic);
            let spec = &skins::SKINS[idx];
            eprintln!(
                "app: dpi resize {} -> {}x{} (card {}x{})",
                spec.id,
                w,
                h,
                card.size().0,
                card.size().1
            );
            if fullscreen_hidden.is_none() {
                renderer.present(card, acrylic, |f| (spec.draw)(f, &snapshot, spec.size));
            }
        }

        // 右键菜单命令（菜单按被右键的卡片生成，这里执行业务）
        for cmd in crate::context_menu::take_cmds() {
            match cmd {
                crate::context_menu::MenuCmd::ToggleCardZMode(idx) => {
                    // 只切**这一张卡**的 置顶/桌面层级：偏好按皮肤 id 落盘，
                    // 其余卡片不受影响；切完按当前层级表整体重排一次 z 序。
                    let Some(spec) = skins::SKINS.get(idx) else {
                        continue;
                    };
                    let next = match z_modes.get(&idx).copied().unwrap_or(default_z) {
                        ZMode::Desktop => ZMode::Topmost,
                        ZMode::Topmost => ZMode::Desktop,
                    };
                    z_modes.insert(idx, next);
                    let mut store = load_pos_store();
                    store.set_card_z(spec.id, next);
                    save_pos(&store);
                    if let Some(new_anchor) = platform::find_desktop_anchor() {
                        anchor = new_anchor;
                    }
                    apply_z(&cards, &z_modes, anchor);
                }
                crate::context_menu::MenuCmd::ToggleCardBackdrop(idx) => {
                    // 只切**这一张卡**的 layered/acrylic：偏好按皮肤 id 落盘，
                    // 其余卡片不受影响。壁纸缓存按「是否还有亚克力卡」启停。
                    let Some(spec) = skins::SKINS.get(idx) else {
                        continue;
                    };
                    let next = match modes.get(&idx).copied().unwrap_or(global_backdrop) {
                        Backdrop::Layered => Backdrop::Acrylic,
                        Backdrop::Acrylic => Backdrop::Layered,
                    };
                    modes.insert(idx, next);
                    let mut store = load_pos_store();
                    store.set_card_backdrop(spec.id, next);
                    save_pos(&store);
                    crate::backdrop::set_enabled(any_acrylic(&modes));
                    if fullscreen_hidden.is_none() {
                        render_all(&renderer, &cards, &snapshot, &modes);
                    }
                }
                crate::context_menu::MenuCmd::ToggleGameMode => {
                    let mut store = load_pos_store();
                    let next = !game_mode;
                    store.set_game_mode(next);
                    save_pos(&store);
                    game_mode = next;
                    if next {
                        // 立刻做一次全屏检测；有全屏应用就本帧隐藏，没有就等下一轮。
                        last_fullscreen_check = Instant::now() - Duration::from_secs(1);
                    } else if fullscreen_hidden.is_some() {
                        // 关掉游戏模式：把隐藏的卡片恢复出来。
                        fullscreen_hidden = None;
                        render_all(&renderer, &cards, &snapshot, &modes);
                        for card in &cards {
                            platform::show_window(card.hwnd());
                        }
                        if let Some(new_anchor) = platform::find_desktop_anchor() {
                            anchor = new_anchor;
                        }
                        apply_z(&cards, &z_modes, anchor);
                    }
                }
                crate::context_menu::MenuCmd::Refresh => {
                    last_stamp = None; // 强制下一轮重读
                }
                crate::context_menu::MenuCmd::RefreshStock => {
                    crate::feed::refresh_stock();
                }
                crate::context_menu::MenuCmd::RefreshWeather => {
                    crate::feed::refresh_weather();
                }
                crate::context_menu::MenuCmd::PickStock(secid, name) => {
                    crate::feed::set_stock(secid, name);
                }
                crate::context_menu::MenuCmd::PickCity(name) => {
                    crate::feed::set_city(name);
                }
                crate::context_menu::MenuCmd::OpenDataDir => {
                    open_data_dir(&cfg.state_path);
                }
                crate::context_menu::MenuCmd::RestoreCards => {
                    // 恢复全部被单独退出的组件：清偏好 → 建缺失窗口。
                    let mut store = load_pos_store();
                    store.card_hidden.clear();
                    save_pos(&store);
                    hidden_ids.clear();
                    let mut added: Vec<Card> = Vec::new();
                    for index in 0..skins::SKINS.len() {
                        if cards.iter().any(|c| c.index() == index) {
                            continue;
                        }
                        if let Some(card) = create_card_at(&renderer, index, &store) {
                            modes.insert(index, card_mode(&store, global_backdrop, &skins::SKINS[index]));
                            z_modes.insert(
                                index,
                                card_z_mode(&store, default_z, &skins::SKINS[index]),
                            );
                            added.push(card);
                        }
                    }
                    for card in &added {
                        if fullscreen_hidden.is_none() {
                            let acrylic = modes.get(&card.index()).copied() == Some(Backdrop::Acrylic);
                            render_card(&renderer, card, &snapshot, acrylic);
                            platform::show_window(card.hwnd());
                        } else {
                            platform::hide_window(card.hwnd());
                        }
                    }
                    cards.extend(added);
                    crate::backdrop::set_enabled(any_acrylic(&modes));
                    if let Some(new_anchor) = platform::find_desktop_anchor() {
                        anchor = new_anchor;
                    }
                    apply_z(&cards, &z_modes, anchor);
                }
                crate::context_menu::MenuCmd::QuitCard(idx) => {
                    // 单独退出这一张：销毁窗口、偏好落盘，其余卡片继续。
                    if let Some(pos) = cards.iter().position(|c| c.index() == idx) {
                        drop(cards.remove(pos)); // Drop：DestroyWindow + 释放目标
                    }
                    let Some(spec) = skins::SKINS.get(idx) else {
                        continue;
                    };
                    hidden_ids.push(spec.id.to_string());
                    let mut store = load_pos_store();
                    store.set_card_hidden(spec.id, true);
                    save_pos(&store);
                    modes.remove(&idx);
                    z_modes.remove(&idx);
                    crate::backdrop::set_enabled(any_acrylic(&modes));
                    if cards.is_empty() {
                        return; // 最后一张卡也退出了 = 整个组件进程退出
                    }
                }
                crate::context_menu::MenuCmd::Quit => {
                    return;
                }
            }
        }

        // 有窗口开始最小化（Win+D 的早期信号）：立即把桌面带卡片重贴一次，
        // 并和前台事件合并安排一次 300ms 后补贴。topmost 卡不参与。
        if platform::take_min_event() {
            if let Some(new_anchor) = platform::find_desktop_anchor() {
                anchor = new_anchor;
            }
            apply_z(&cards, &z_modes, anchor);
            deferred_reband_at = Some(Instant::now() + Duration::from_millis(300));
            shell_transition_until = Some(Instant::now() + Duration::from_millis(900));
        }

        // 前台变化（切窗 / Win+D / 激活桌面）：与 Rainmeter 同模型——
        // 不做 owner 绑定，而是在这里立刻把 desktop 卡片重新贴回「紧贴桌面
        // 之上、位于所有普通窗口之下」的 z 带。一次 SetWindowPos，无轮询。
        if platform::take_fg_event() {
            if let Some(new_anchor) = platform::find_desktop_anchor() {
                anchor = new_anchor;
            }
            apply_z(&cards, &z_modes, anchor);
            // Win+D 有两个方向：显示桌面（前台变桌面）和恢复窗口（前台变回
            // 普通应用）。两个方向 shell 都可能在我们重贴之后再把卡片抬一次，
            // 所以统一补一次 300ms 重贴。
            deferred_reband_at = Some(Instant::now() + Duration::from_millis(300));
            shell_transition_until = Some(Instant::now() + Duration::from_millis(900));
        }
        if let Some(until) = shell_transition_until {
            if Instant::now() >= until {
                shell_transition_until = None;
                platform::clear_shell_transition();
                // Win+D 还原动画末尾，系统可能再把卡片抬回顶层。
                // 过渡结束时补一次真正的 z 带归位（只此一次，非高频，不会闪）。
                if let Some(new_anchor) = platform::find_desktop_anchor() {
                    anchor = new_anchor;
                }
                apply_z(&cards, &z_modes, anchor);
            }
        }
        if let Some(at) = deferred_reband_at {
            if Instant::now() >= at {
                deferred_reband_at = None;
                if let Some(new_anchor) = platform::find_desktop_anchor() {
                    anchor = new_anchor;
                }
                apply_z(&cards, &z_modes, anchor);
            }
        }

        // ---- 数据自抓：按来源只重绘受影响的卡 ----
        // 行情 60s 轮询、歌词 400ms 进度都属于高频更新；以前每次把五张卡
        // 整帧重画（2× DPI 下 ~250ms），空闲 CPU 被拉到不可接受的水平。
        let mut dirty = crate::feed::take_dirty();
        if crate::lyrics::take_dirty() {
            dirty |= crate::feed::DIRTY_LYRICS;
        }
        // 滚轮只对行情卡生效（Rainmeter：滚轮切分时/日K）。
        let wheel_on_stock = platform::take_wheel_events().iter().any(|(idx, _)| {
            crate::skins::SKINS
                .get(*idx)
                .is_some_and(|s| s.id == "stock")
        });
        if wheel_on_stock {
            crate::feed::cycle_mode();
            dirty |= crate::feed::DIRTY_STOCK;
        }
        if dirty != 0 && !cards.is_empty() {
            for card in &cards {
                let hit = match skins::SKINS[card.index()].id {
                    "stock" => dirty & crate::feed::DIRTY_STOCK != 0,
                    "weather" => dirty & crate::feed::DIRTY_WEATHER != 0,
                    "lyrics" => dirty & crate::feed::DIRTY_LYRICS != 0,
                    _ => false,
                };
                if hit && fullscreen_hidden.is_none() {
                    let acrylic = modes.get(&card.index()).copied() == Some(Backdrop::Acrylic);
                    render_card(&renderer, card, &snapshot, acrylic);
                }
            }
        }

        // ---- 数据监视：宿主按固定节奏重写 state.json（内容常常完全相同）----
        // mtime/大小只作廉价触发；字节哈希过滤原样重写；最后再按**可见
        // 数据**（WidgetSnapshot::data_eq）过滤宿主日志/连接状态之类的
        // 非绘制字段——三层都通过才重绘。
        if let Some(stamp) = state_stamp(&cfg.state_path) {
            if Some(stamp) != last_stamp {
                last_stamp = Some(stamp);
                let hash = state_hash(&cfg.state_path);
                if hash != last_state_hash {
                    last_state_hash = hash;
                    if let Some(snap) = crate::layout::load_snapshot(&cfg.state_path) {
                        if !snapshot.data_eq(&snap) {
                            snapshot = snap;
                            if !cards.is_empty() && fullscreen_hidden.is_none() {
                                render_all(&renderer, &cards, &snapshot, &modes);
                            }
                            last_today = snapshot.today();
                        }
                    }
                }
            }
        }

        // 拖动位置落盘：按皮肤 id 存，引擎与具体皮肤无关
        let moved = platform::take_moved();
        if !moved.is_empty() && !cards.is_empty() {
            let mut store = load_pos_store();
            let mut parts: Vec<String> = Vec::new();
            for (idx, (x, y)) in &moved {
                if let Some(spec) = skins::SKINS.get(*idx) {
                    store.positions.insert(spec.id.to_string(), (*x, *y));
                    parts.push(format!("{}={},{}", spec.id, x, y));
                }
            }
            eprintln!("app: persist {}", parts.join(" "));
            save_pos(&store);
            // 拖动只是移动窗口：layered 模式下卡片内容与位置无关，不必重绘
            // （CPU 后端整帧 ~6ms，拖动时每帧重绘 5 张卡会白烧一个核）。
            // 亚克力底图要按新位置重新取景，只重绘移动的**亚克力**卡片。
            for (idx, _) in &moved {
                if modes.get(idx).copied() != Some(Backdrop::Acrylic) {
                    continue;
                }
                if fullscreen_hidden.is_none() {
                    if let Some(card) = cards.iter().find(|c| c.index() == *idx) {
                        render_card(&renderer, card, &snapshot, true);
                    }
                }
            }
        } else if !moved.is_empty() {
            // 没有卡片可归属：放回队列，等维护循环重建窗口后再落盘
            platform::return_moved(moved);
        }

        // 跨天：56 格热力按「今天」滚动
        let today = WidgetSnapshot {
            now_millis: local_now_millis(),
            ..Default::default()
        }
        .today();
        if today != last_today {
            last_today = today;
            snapshot.now_millis = local_now_millis();
            if !cards.is_empty() && fullscreen_hidden.is_none() {
                render_all(&renderer, &cards, &snapshot, &modes);
            }
        }

        // 维护（2 秒一次）：桌面宿主若换了（explorer 重启）则更新锚点；
        // 卡片窗口若意外丢失（例如被系统销毁）则重建并一次性贴回。
        if last_maint.elapsed() >= Duration::from_secs(2) {
            last_maint = Instant::now();
            // 壁纸换图/分辨率变化：系统广播（WM_SETTINGCHANGE/SPI_SETDESK
            // WALLPAPER、WM_DISPLAYCHANGE）会置脏位，这里立即重抓底图并重绘。
            // 平时不轮询截图——15MP 的 PrintWindow 每次要几百毫秒，会破坏
            // 「闲置 CPU = 0」；`refresh(false)` 只保留很长的兜底过期时间。
            let force = platform::take_backdrop_dirty();
            if crate::backdrop::refresh(force) && !cards.is_empty() && fullscreen_hidden.is_none() {
                render_all(&renderer, &cards, &snapshot, &modes);
            }
            if let Some(new_anchor) = platform::find_desktop_anchor() {
                anchor = new_anchor;
            }
            // 可见卡片窗口数应与存活卡片一致；被系统意外销毁则按当前
            // 每卡配置整体重建（hidden 的组件不建）。
            if platform::card_window_count() != cards.len() {
                cards.clear(); // 销毁旧窗口（Drop：DestroyWindow + 释放目标）
                let store = load_pos_store();
                let (new_cards, new_modes) =
                    create_cards(&renderer, &store, global_backdrop, &hidden_ids);
                if !new_cards.is_empty() {
                    if fullscreen_hidden.is_none() {
                        render_all(&renderer, &new_cards, &snapshot, &new_modes);
                        for card in &new_cards {
                            platform::show_window(card.hwnd());
                        }
                    } else {
                        for card in &new_cards {
                            platform::hide_window(card.hwnd());
                        }
                    }
                    cards = new_cards;
                    modes = new_modes;
                    z_modes = cards
                        .iter()
                        .map(|c| {
                            let spec = &skins::SKINS[c.index()];
                            (c.index(), card_z_mode(&store, default_z, spec))
                        })
                        .collect();
                    apply_z(&cards, &z_modes, anchor);
                } else {
                    cards = new_cards;
                    modes = new_modes;
                    z_modes.clear();
                }
            }
        }

        // 拖动中高频泵消息保证跟手；空闲用 MsgWait 阻塞等待——
        // 有消息（含 WinEvent 回调）立即唤醒，超时 200ms 兜底数据监视。
        let timeout = if platform::is_dragging() || deferred_reband_at.is_some() {
            16
        } else {
            200
        };
        platform::wait_message(timeout);    }
}

/// 按 z 模式放置卡片。topmost：压到最顶；desktop：贴回桌面锚点之上。
/// explorer.exe 打开数据文件所在目录（右键菜单）。
fn open_data_dir(state_path: &std::path::Path) {
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let Some(dir) = state_path.parent() else {
        return;
    };
    unsafe {
        let verb: Vec<u16> = "open\0".encode_utf16().collect();
        let path: Vec<u16> = format!("{}\0", dir.display()).encode_utf16().collect();
        let _ = ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(path.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
}

/// 本地当前时间的 UTC 毫秒。
fn local_now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 数据文件戳（mtime 纳秒 + 大小），用来**廉价**发现宿主落盘。
fn state_stamp(path: &std::path::Path) -> Option<(u128, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some((mtime, meta.len()))
}

/// 数据文件内容哈希（FNV-1a 64）。宿主会被 LAN 组播等事件驱动、每 2 秒
/// 左右重写一次 state.json，内容经常与上次完全相同；只有内容哈希变化
/// 才值得重新解析 + 重绘（读 1.2MB + 哈希 ≈ 零点几毫秒）。
fn state_hash(path: &std::path::Path) -> Option<u64> {
    let data = std::fs::read(path).ok()?;
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in &data {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    Some(h)
}
