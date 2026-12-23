//! 右键菜单：**每张卡片按自己的类型**弹出不同菜单。
//!
//! 菜单在 WndProc 的 WM_RBUTTONUP 里弹出（TrackPopupMenu 内部泵消息，
//! 阻塞期间拖动等事件不受影响），选中项以 [`MenuCmd`] 存入静态队列，
//! 引擎主循环取走执行——平台层不做任何业务决策。
//!
//! 每卡可配置的项：
//! - 亚克力模糊背景（勾选 = 这张卡用壁纸真模糊；关闭 = 纯深色玻璃；
//!   偏好按皮肤 id 落盘，各卡互不影响）；
//! - 刷新：行情卡「刷新行情」、天气卡「刷新天气」、其余「刷新数据」；
//! - 行情卡专属「切换股票」子菜单（勾选当前股票）；
//! - 天气卡专属「切换城市」子菜单（勾选当前城市）；
//! - 「退出此组件」（只关这一张，偏好落盘；其余存活卡片的菜单里出现
//!   「恢复已关闭的组件」）；
//! - 全局项：置顶开关、打开数据目录、退出整个 GlassDeck。

use std::sync::Mutex;

use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, PostMessageW, SetForegroundWindow, TrackPopupMenuEx,
    HMENU, MF_CHECKED, MF_POPUP, MF_SEPARATOR, MF_STRING, TPM_RETURNCMD, TPM_RIGHTBUTTON,
};

/// 菜单命令（引擎执行）。携带皮肤索引的命令按卡定位。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MenuCmd {
    /// 切换**这张卡**的 置顶/跟随桌面（皮肤索引）。
    ToggleCardZMode(usize),
    /// 切换**这张卡**的 layered/acrylic 背景（皮肤索引）。
    ToggleCardBackdrop(usize),
    /// 立即重新读数据文件并重绘。
    Refresh,
    /// 只重抓行情。
    RefreshStock,
    /// 只重抓天气。
    RefreshWeather,
    /// 切换行情卡股票（预设列表）。
    PickStock(&'static str, &'static str),
    /// 切换天气卡城市（预设列表，键为城市名）。
    PickCity(&'static str),
    /// 打开数据文件所在目录。
    OpenDataDir,
    /// 恢复全部被单独退出的组件。
    RestoreCards,
    /// 单独退出某张卡片（皮肤索引）。
    QuitCard(usize),
    /// 切换高性能模式（卡片保持显示，数据更新不主动重绘，点按/滚轮时刷新）。
    ToggleGameMode,
    /// 退出整个进程。
    Quit,
}

// WndProc 弹菜单后写入，主循环取走。
static PENDING: Mutex<Vec<MenuCmd>> = Mutex::new(Vec::new());

/// 取走全部待执行命令。
pub fn take_cmds() -> Vec<MenuCmd> {
    std::mem::take(&mut PENDING.lock().unwrap())
}

/// 菜单资源 id（从 1 起；股票/城市子菜单用独立编号段）。
const ID_TOGGLE_PIN: i32 = 1;
const ID_TOGGLE_CARD_BACKDROP: i32 = 2;
const ID_REFRESH: i32 = 3;
const ID_OPEN_DATA_DIR: i32 = 4;
const ID_QUIT_ALL: i32 = 5;
const ID_REFRESH_STOCK: i32 = 6;
const ID_REFRESH_WEATHER: i32 = 7;
const ID_RESTORE: i32 = 8;
const ID_QUIT_CARD: i32 = 9;
const ID_TOGGLE_GAME_MODE: i32 = 10;
/// 预设股票子菜单从 100 起（与 [`crate::feed::PRESETS`] 下标对应）。
const ID_STOCK_BASE: i32 = 100;
/// 预设城市子菜单从 200 起（与 [`crate::feed::CITIES`] 下标对应）。
const ID_CITY_BASE: i32 = 200;

/// 在 (x, y) 屏幕坐标处弹出菜单并阻塞到用户选择/取消。
/// `card_index` 是被右键的那张卡的皮肤索引（决定菜单内容与勾选态）。
pub fn popup(hwnd: HWND, x: i32, y: i32, card_index: usize) {
    let Some(spec) = crate::skins::SKINS.get(card_index) else {
        return;
    };
    let store = crate::persist::load_pos_store();
    let acrylic = store
        .card_backdrop(spec.id)
        .or(store.backdrop())
        .unwrap_or(crate::Backdrop::Acrylic)
        == crate::Backdrop::Acrylic;
    // 每卡层级：显式单卡偏好 > 全局缺省。
    let z_topmost = store.card_z(spec.id).unwrap_or(store.z_mode())
        == crate::persist::ZMode::Topmost;
    let has_hidden = !store.card_hidden.is_empty();
    let game_mode = store.game_mode();

    let wide = |t: &str| -> Vec<u16> { t.encode_utf16().chain(std::iter::once(0)).collect() };
    let pin_label = if z_topmost {
        wide("取消置顶（跟随桌面）")
    } else {
        wide("置顶显示")
    };    let backdrop_label = wide("亚克力模糊背景（此组件）");
    let refresh_label = wide("刷新数据");
    let restore_label = wide("恢复已关闭的组件");
    let open_label = wide("打开数据目录");
    let game_mode_label = wide("高性能模式（内容保持，点按刷新）");
    let quit_card_label = wide(&format!("退出「{}」", spec.title));
    let quit_all_label = wide("退出 GlassDeck（全部）");

    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        let add = |m: HMENU, flags: u32, id: i32, text: &[u16]| {
            let _ = AppendMenuW(
                m,
                windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS(flags),
                id as usize,
                PCWSTR(text.as_ptr()),
            );
        };
        let checked = if z_topmost { MF_CHECKED.0 } else { 0 };
        add(menu, MF_STRING.0 | checked, ID_TOGGLE_PIN, &pin_label);
        let checked_backdrop = if acrylic { MF_CHECKED.0 } else { 0 };
        add(
            menu,
            MF_STRING.0 | checked_backdrop,
            ID_TOGGLE_CARD_BACKDROP,
            &backdrop_label,
        );
        add(menu, MF_STRING.0, ID_REFRESH, &refresh_label);
        let checked_game = if game_mode { MF_CHECKED.0 } else { 0 };
        add(
            menu,
            MF_STRING.0 | checked_game,
            ID_TOGGLE_GAME_MODE,
            &game_mode_label,
        );

        // ---- 卡片专属项 ----
        match spec.id {
            "stock" => {
                let stock_label = wide("刷新行情");
                add(menu, MF_STRING.0, ID_REFRESH_STOCK, &stock_label);
                // 「切换股票」子菜单（Rainmeter StockMenu 同款，勾选当前）
                let Ok(stock_menu) = CreatePopupMenu() else {
                    return;
                };
                let cur_secid = crate::feed::prefs_snapshot().secid;
                for (i, (secid, name)) in crate::feed::PRESETS.iter().enumerate() {
                    let mark = if *secid == cur_secid { MF_CHECKED.0 } else { 0 };
                    add(
                        stock_menu,
                        MF_STRING.0 | mark,
                        ID_STOCK_BASE + i as i32,
                        &wide(&format!("{name}\0")),
                    );
                }
                let switch_label = wide("切换股票");
                let _ = AppendMenuW(
                    menu,
                    windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS(
                        MF_STRING.0 | MF_POPUP.0,
                    ),
                    stock_menu.0 as usize,
                    PCWSTR(switch_label.as_ptr()),
                );
            }
            "weather" => {
                let weather_label = wide("刷新天气");
                add(menu, MF_STRING.0, ID_REFRESH_WEATHER, &weather_label);
                // 「切换城市」子菜单（勾选当前城市）
                let Ok(city_menu) = CreatePopupMenu() else {
                    return;
                };
                let cur_city = crate::feed::city_by_name(&crate::feed::prefs_snapshot().city);
                for (i, city) in crate::feed::CITIES.iter().enumerate() {
                    let mark = if city.name == cur_city.name {
                        MF_CHECKED.0
                    } else {
                        0
                    };
                    add(
                        city_menu,
                        MF_STRING.0 | mark,
                        ID_CITY_BASE + i as i32,
                        &wide(&format!("{}\0", city.name)),
                    );
                }
                let switch_label = wide("切换城市");
                let _ = AppendMenuW(
                    menu,
                    windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS(
                        MF_STRING.0 | MF_POPUP.0,
                    ),
                    city_menu.0 as usize,
                    PCWSTR(switch_label.as_ptr()),
                );
            }
            _ => {}
        }

        add(menu, MF_STRING.0, ID_OPEN_DATA_DIR, &open_label);
        if has_hidden {
            add(menu, MF_STRING.0, ID_RESTORE, &restore_label);
        }
        // 分隔线：id=0、无文本
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        add(menu, MF_STRING.0, ID_QUIT_CARD, &quit_card_label);
        add(menu, MF_STRING.0, ID_QUIT_ALL, &quit_all_label);

        // 标准做法：先 SetForegroundWindow 再弹，选完补一个 WM_NULL 让
        // 菜单正常消失（弹出菜单要求弹出者拥有前台）。
        let _ = SetForegroundWindow(hwnd);
        // TPM_RETURNCMD：返回值直接是选中的菜单 id
        let picked =
            TrackPopupMenuEx(menu, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, x, y, hwnd, None).0;
        let _ = DestroyMenu(menu);
        let _ = PostMessageW(
            Some(hwnd),
            0,
            windows::Win32::Foundation::WPARAM(0),
            windows::Win32::Foundation::LPARAM(0),
        ); // WM_NULL

        if picked > 0 {
            let cmd = match picked {
                ID_TOGGLE_PIN => MenuCmd::ToggleCardZMode(card_index),
                ID_TOGGLE_CARD_BACKDROP => MenuCmd::ToggleCardBackdrop(card_index),
                ID_REFRESH => MenuCmd::Refresh,
                ID_TOGGLE_GAME_MODE => MenuCmd::ToggleGameMode,
                ID_REFRESH_STOCK => MenuCmd::RefreshStock,
                ID_REFRESH_WEATHER => MenuCmd::RefreshWeather,
                ID_OPEN_DATA_DIR => MenuCmd::OpenDataDir,
                ID_RESTORE => MenuCmd::RestoreCards,
                ID_QUIT_CARD => MenuCmd::QuitCard(card_index),
                ID_QUIT_ALL => MenuCmd::Quit,
                p if p >= ID_STOCK_BASE && p < ID_CITY_BASE => {
                    let i = (p - ID_STOCK_BASE) as usize;
                    match crate::feed::PRESETS.get(i) {
                        Some(&(secid, name)) => MenuCmd::PickStock(secid, name),
                        None => return,
                    }
                }
                p if p >= ID_CITY_BASE => {
                    let i = (p - ID_CITY_BASE) as usize;
                    match crate::feed::CITIES.get(i) {
                        Some(city) => MenuCmd::PickCity(city.name),
                        None => return,
                    }
                }
                _ => return,
            };
            PENDING.lock().unwrap().push(cmd);
        }
    }
}
