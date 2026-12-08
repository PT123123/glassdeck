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
//! ## 层级模式（右键菜单切换）
//! - desktop（默认）：卡片紧贴桌面之上、普通窗口之下；
//! - topmost：始终置顶（跳过桌面 z 带重排）。选择随 widget_pos.json 持久化。
//!
//! ## 数据监视
//! 宿主写盘 → 本进程发现文件变化（mtime + 大小）→ 重绘。命令行 `--state`
//! 指定数据文件路径；框架不链接宿主代码，数据契约是纯 JSON（`layout` 模块）。

use std::time::{Duration, Instant};

use windows::Win32::Foundation::RECT;

use crate::dcomp::AcrylicCard;
use crate::layout::WidgetSnapshot;
use crate::persist::{load_pos_store, save_pos};
use crate::platform;
use crate::render::{Card, Gpu};
use crate::skins::{self};
use crate::Config;

/// 统一的卡片呈现入口：layered（GPU）或 acrylic（CPU+DComp）。
enum CardBox {
    Layered(Card),
    Acrylic(AcrylicCard),
}

impl CardBox {
    fn hwnd(&self) -> windows::Win32::Foundation::HWND {
        match self {
            CardBox::Layered(c) => c.hwnd(),
            CardBox::Acrylic(c) => c.hwnd(),
        }
    }

    fn index(&self) -> usize {
        match self {
            CardBox::Layered(c) => c.index(),
            CardBox::Acrylic(c) => c.index(),
        }
    }

    /// 渲染一帧。layered 走 GPU（D2D 画图形 + 图集 blit 文字），
    /// acrylic 走 CPU 光栅（同一皮肤代码、同一图集）。
    fn present(
        &self,
        gpu: Option<&Gpu>,
        atlas: &crate::glyph_atlas::GlyphAtlas,
        snapshot: &WidgetSnapshot,
    ) {
        let spec = &skins::SKINS[self.index()];
        match self {
            CardBox::Layered(c) => {
                if let Some(gpu) = gpu {
                    c.present(gpu, |f| (spec.draw)(f, snapshot, spec.size));
                }
            }
            CardBox::Acrylic(c) => {
                c.present(atlas, |f| (spec.draw)(f, snapshot, spec.size));
            }
        }
    }
}

/// 为全部皮肤建卡片窗口 + 渲染目标。
fn create_cards(
    backdrop: crate::Backdrop,
    gpu: Option<&Gpu>,
    atlas: &crate::glyph_atlas::GlyphAtlas,
    store: &crate::persist::WidgetPosStore,
) -> Vec<CardBox> {
    let mut cards: Vec<CardBox> = Vec::new();
    for (index, spec) in skins::SKINS.iter().enumerate() {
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
        let Some(hwnd) = platform::create_card_window(index, spec.title, pos, w, h, backdrop)
        else {
            eprintln!("app: card {index} ({}) window create failed", spec.id);
            continue;
        };
        let card = match backdrop {
            crate::Backdrop::Layered => {
                gpu.and_then(|g| Card::new(g, index, hwnd, w, h).map(CardBox::Layered))
            }
            crate::Backdrop::Acrylic => AcrylicCard::new(hwnd, index, w, h).map(CardBox::Acrylic),
        };
        match card {
            Some(c) => cards.push(c),
            None => eprintln!("app: card {index} ({}) render target failed", spec.id),
        }
    }
    let _ = atlas; // atlas 由各 Card 自持（layered 在 Gpu 内、acrylic present 传入）
    cards
}

/// 建卡片；亚克力后端不可用（驱动/系统限制）时自动回退 layered 并落盘，
/// 避免出现「选了亚克力 → 全部组件消失」。
fn create_cards_with_fallback(
    backdrop: &mut crate::Backdrop,
    gpu: &mut Option<Gpu>,
    atlas: &crate::glyph_atlas::GlyphAtlas,
    store: &crate::persist::WidgetPosStore,
) -> Vec<CardBox> {
    let mut cards = create_cards(*backdrop, gpu.as_ref(), atlas, store);
    if cards.is_empty() && *backdrop == crate::Backdrop::Acrylic {
        eprintln!("app: acrylic backend failed, falling back to layered");
        *backdrop = crate::Backdrop::Layered;
        *gpu = Gpu::new();
        platform::set_backdrop_acrylic(false);
        if gpu.is_some() {
            cards = create_cards(*backdrop, gpu.as_ref(), atlas, store);
            if !cards.is_empty() {
                let mut s = load_pos_store();
                s.set_backdrop(*backdrop);
                save_pos(&s);
            }
        }
    }
    cards
}

/// 引擎只做调度：皮肤自己决定画什么（`SkinSpec::draw`）。
fn render_all(
    gpu: Option<&Gpu>,
    atlas: &crate::glyph_atlas::GlyphAtlas,
    cards: &[CardBox],
    snapshot: &WidgetSnapshot,
) {
    for card in cards {
        card.present(gpu, atlas, snapshot);
    }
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

    // 图集两种模式都需要（layered：DIB blit；acrylic：CPU blit）。
    let Some(atlas) = crate::glyph_atlas::GlyphAtlas::load() else {
        eprintln!("app: glyph atlas load failed");
        return;
    };
    let store = load_pos_store();
    // 背景方式：用户在右键菜单里选过（widget_pos.json 落盘）就用用户的，
    // 否则跟随宿主命令行。
    let mut backdrop = store.backdrop().unwrap_or(cfg.backdrop);
    let mut gpu: Option<Gpu> = match backdrop {
        crate::Backdrop::Layered => Gpu::new(),
        crate::Backdrop::Acrylic => None,
    };
    if backdrop == crate::Backdrop::Layered && gpu.is_none() {
        eprintln!("app: GPU init failed");
        return;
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
    let mut z_mode = store.z_mode();
    platform::set_zmode_topmost(z_mode == crate::persist::ZMode::Topmost);
    platform::set_backdrop_acrylic(backdrop == crate::Backdrop::Acrylic);
    let mut cards: Vec<CardBox> =
        create_cards_with_fallback(&mut backdrop, &mut gpu, &atlas, &store);
    if cards.is_empty() {
        eprintln!("app: no card created");
        return;
    }
    platform::set_ready();
    let mut anchor = anchor0;
    unsafe {
        let h = cards[0].hwnd();
        let mut rc = RECT::default();
        let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowRect(h, &mut rc);
        eprintln!(
            "app: win_dpi={} rect=({},{})-({},{}) backdrop={:?}",
            platform::window_dpi(h),
            rc.left,
            rc.top,
            rc.right,
            rc.bottom,
            backdrop
        );
    }

    // 初次数据：读当前数据文件；读不到就渲染空态（宿主还没起过）
    let mut snapshot = crate::layout::load_snapshot(&cfg.state_path).unwrap_or_default();
    render_all(gpu.as_ref(), &atlas, &cards, &snapshot);
    for card in &cards {
        platform::show_window(card.hwnd());
    }
    // 按 z 模式定位：topmost 直接压顶；desktop 贴回桌面之上
    place_cards(&mut anchor, z_mode);

    let mut last_stamp = state_stamp(&cfg.state_path);
    let mut last_today = snapshot.today();
    let mut last_maint = Instant::now();
    // Win+D 过渡期只补一次重贴：MIN/FG 两个事件合并到同一个时间点，
    // 避免高频 SetWindowPos 造成的图标层重排/组件闪烁。
    let mut deferred_reband_at: Option<Instant> = None;
    let mut shell_transition_until: Option<Instant> = None;

    loop {
        // 泵消息：命中测试 / 拖动 / WM_MOVE / WM_CLOSE / 右键菜单 / WinEvent 回调
        platform::pump_messages();
        if platform::quit_requested() {
            break;
        }

        // 右键菜单命令（菜单在 WndProc 里弹出，这里执行业务）
        for cmd in crate::context_menu::take_cmds() {
            match cmd {
                crate::context_menu::MenuCmd::ToggleZMode => {
                    z_mode = z_mode.toggled();
                    let mut store = load_pos_store();
                    store.set_z_mode(z_mode);
                    save_pos(&store);
                    platform::set_zmode_topmost(z_mode == crate::persist::ZMode::Topmost);
                    place_cards(&mut anchor, z_mode);
                }
                crate::context_menu::MenuCmd::ToggleBackdrop => {
                    // layered ↔ acrylic：两种模式的窗口扩展样式（WS_EX_LAYERED
                    // vs WS_EX_NOREDIRECTIONBITMAP）与渲染后端都不同，无法原地
                    // 切换，只能整进程重建卡片窗口（同维护循环的重建路径）。
                    backdrop = backdrop.toggled();
                    let mut store = load_pos_store();
                    store.set_backdrop(backdrop);
                    save_pos(&store);
                    platform::set_backdrop_acrylic(backdrop == crate::Backdrop::Acrylic);
                    cards.clear(); // 销毁旧窗口（Drop：DestroyWindow + 释放 DComp 目标）
                    gpu = match backdrop {
                        crate::Backdrop::Layered => Gpu::new(),
                        crate::Backdrop::Acrylic => None,
                    };
                    if backdrop == crate::Backdrop::Layered && gpu.is_none() {
                        // GPU 初始化失败（驱动/远程会话）：回退亚克力并保留选择
                        eprintln!("app: GPU re-init failed, staying acrylic");
                        backdrop = crate::Backdrop::Acrylic;
                        platform::set_backdrop_acrylic(true);
                    }
                    let store = load_pos_store();
                    let new_cards =
                        create_cards_with_fallback(&mut backdrop, &mut gpu, &atlas, &store);
                    if !new_cards.is_empty() {
                        render_all(gpu.as_ref(), &atlas, &new_cards, &snapshot);
                        for card in &new_cards {
                            platform::show_window(card.hwnd());
                        }
                        place_cards(&mut anchor, z_mode);
                    }
                    cards = new_cards;
                }
                crate::context_menu::MenuCmd::Refresh => {
                    last_stamp = None; // 强制下一轮重读
                }
                crate::context_menu::MenuCmd::RefreshFeed => {
                    crate::feed::refresh_all();
                }
                crate::context_menu::MenuCmd::PickStock(secid, name) => {
                    crate::feed::set_stock(secid, name);
                }
                crate::context_menu::MenuCmd::OpenDataDir => {
                    open_data_dir(&cfg.state_path);
                }
                crate::context_menu::MenuCmd::Quit => {
                    return;
                }
            }
        }

        // 有窗口开始最小化（Win+D 的早期信号）：立即重贴一次（desktop 模式），
        // 并和前台事件合并安排一次 300ms 后补贴。
        if platform::take_min_event() && z_mode == crate::persist::ZMode::Desktop {
            if let Some(new_anchor) = platform::find_desktop_anchor() {
                anchor = new_anchor;
            }
            platform::place_above_desktop(anchor);
            deferred_reband_at = Some(Instant::now() + Duration::from_millis(300));
            shell_transition_until = Some(Instant::now() + Duration::from_millis(900));
        }

        // 前台变化（切窗 / Win+D / 激活桌面）：与 Rainmeter 同模型——
        // 不做 owner 绑定，而是在这里立刻把卡片重新贴回「紧贴桌面之上、
        // 位于所有普通窗口之下」的 z 带。一次 SetWindowPos，无轮询。
        if platform::take_fg_event() && z_mode == crate::persist::ZMode::Desktop {
            if let Some(new_anchor) = platform::find_desktop_anchor() {
                anchor = new_anchor;
            }
            platform::place_above_desktop(anchor);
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
                if z_mode == crate::persist::ZMode::Desktop {
                    if let Some(new_anchor) = platform::find_desktop_anchor() {
                        anchor = new_anchor;
                    }
                    platform::place_above_desktop(anchor);
                }
            }
        }
        if let Some(at) = deferred_reband_at {
            if Instant::now() >= at {
                deferred_reband_at = None;
                if z_mode == crate::persist::ZMode::Desktop {
                    if let Some(new_anchor) = platform::find_desktop_anchor() {
                        anchor = new_anchor;
                    }
                    platform::place_above_desktop(anchor);
                }
            }
        }

        // ---- 数据自抓：feed 线程抓到新行情/天气 → 重绘；滚轮 → 切走势模式 ----
        let mut feed_dirty = crate::feed::take_dirty();
        if crate::lyrics::take_dirty() {
            feed_dirty = true;
        }
        // 滚轮只对行情卡生效（Rainmeter：滚轮切分时/日K）。
        let wheel_on_stock = platform::take_wheel_events().iter().any(|(idx, _)| {
            crate::skins::SKINS
                .get(*idx)
                .is_some_and(|s| s.id == "stock")
        });
        if wheel_on_stock {
            crate::feed::cycle_mode();
            feed_dirty = true;
        }
        if feed_dirty && !cards.is_empty() {
            render_all(gpu.as_ref(), &atlas, &cards, &snapshot);
        }

        // ---- 数据监视：宿主每次落盘（同步/设置变更）这里就会重绘 ----
        if let Some(stamp) = state_stamp(&cfg.state_path) {
            if Some(stamp) != last_stamp {
                last_stamp = Some(stamp);
                if let Some(snap) = crate::layout::load_snapshot(&cfg.state_path) {
                    snapshot = snap;
                    if !cards.is_empty() {
                        render_all(gpu.as_ref(), &atlas, &cards, &snapshot);
                    }
                    last_today = snapshot.today();
                }
            }
        }

        // 拖动位置落盘：按皮肤 id 存，引擎与具体皮肤无关
        let moved = platform::take_moved();
        if !moved.is_empty() && !cards.is_empty() {
            let mut store = load_pos_store();
            let mut parts: Vec<String> = Vec::new();
            for (idx, (x, y)) in moved {
                if let Some(spec) = skins::SKINS.get(idx) {
                    store.positions.insert(spec.id.to_string(), (x, y));
                    parts.push(format!("{}={},{}", spec.id, x, y));
                }
            }
            eprintln!("app: persist {}", parts.join(" "));
            save_pos(&store);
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
            if !cards.is_empty() {
                render_all(gpu.as_ref(), &atlas, &cards, &snapshot);
            }
        }

        // 维护（2 秒一次）：桌面宿主若换了（explorer 重启）则更新锚点；
        // 卡片窗口若意外丢失（例如被系统销毁）则重建并一次性贴回。
        if last_maint.elapsed() >= Duration::from_secs(2) {
            last_maint = Instant::now();
            if let Some(new_anchor) = platform::find_desktop_anchor() {
                anchor = new_anchor;
            }
            if platform::card_window_count() != skins::SKINS.len() {
                cards.clear(); // 销毁旧窗口（Drop：DestroyWindow + 释放目标）
                let store = load_pos_store();
                let new_cards = create_cards_with_fallback(&mut backdrop, &mut gpu, &atlas, &store);
                if !new_cards.is_empty() {
                    render_all(gpu.as_ref(), &atlas, &new_cards, &snapshot);
                    for card in &new_cards {
                        platform::show_window(card.hwnd());
                    }
                    place_cards(&mut anchor, z_mode);
                }
                cards = new_cards;
            }
        }

        // 拖动中高频泵消息保证跟手；空闲用 MsgWait 阻塞等待——
        // 有消息（含 WinEvent 回调）立即唤醒，超时 200ms 兜底数据监视。
        let timeout = if platform::is_dragging() || deferred_reband_at.is_some() {
            16
        } else {
            200
        };
        platform::wait_message(timeout);
    }
}

/// 按 z 模式放置卡片。topmost：压到最顶；desktop：贴回桌面锚点之上。
fn place_cards(anchor: &mut isize, z_mode: crate::persist::ZMode) {
    match z_mode {
        crate::persist::ZMode::Topmost => platform::place_topmost(),
        crate::persist::ZMode::Desktop => platform::place_above_desktop(*anchor),
    }
}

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

/// 数据文件戳（mtime 纳秒 + 大小），用来发现宿主落盘。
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
