//! 右键菜单：卡片上的弹出菜单（置顶切换 / 亚克力切换 / 刷新 / 打开数据目录 / 退出）。
//!
//! 菜单在 WndProc 的 WM_RBUTTONUP 里弹出（TrackPopupMenu 内部泵消息，
//! 阻塞期间拖动等事件不受影响），选中项以 [`MenuCmd`] 存入静态队列，
//! 引擎主循环取走执行——平台层不做任何业务决策。

use std::sync::Mutex;

use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, PostMessageW, SetForegroundWindow, TrackPopupMenuEx,
    HMENU, MF_CHECKED, MF_POPUP, MF_SEPARATOR, MF_STRING, TPM_RETURNCMD, TPM_RIGHTBUTTON,
};

/// 菜单命令（引擎执行）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MenuCmd {
    /// 切换 置顶/跟随桌面。
    ToggleZMode,
    /// 切换 layered/acrylic 背景（整进程重建卡片窗口）。
    ToggleBackdrop,
    /// 立即重新读数据文件并重绘。
    Refresh,
    /// 行情/天气立即重抓（Rainmeter 左键刷新同款）。
    RefreshFeed,
    /// 打开数据文件所在目录。
    OpenDataDir,
    /// 切换行情卡股票（预设列表）。
    PickStock(&'static str, &'static str),
    /// 退出进程。
    Quit,
}

// WndProc 弹菜单后写入，主循环取走。
static PENDING: Mutex<Vec<MenuCmd>> = Mutex::new(Vec::new());

/// 取走全部待执行命令。
pub fn take_cmds() -> Vec<MenuCmd> {
    std::mem::take(&mut PENDING.lock().unwrap())
}

/// 菜单资源 id（从 1 起）。
const ID_TOGGLE_PIN: i32 = 1;
const ID_TOGGLE_BACKDROP: i32 = 2;
const ID_REFRESH: i32 = 3;
const ID_OPEN_DATA_DIR: i32 = 4;
const ID_QUIT: i32 = 5;
const ID_REFRESH_FEED: i32 = 6;
/// 预设股票子菜单从 100 起（与 [`crate::feed::PRESETS`] 下标对应）。
const ID_STOCK_BASE: i32 = 100;

/// 在 (x, y) 屏幕坐标处弹出菜单并阻塞到用户选择/取消。
pub fn popup(hwnd: HWND, x: i32, y: i32, z_mode_topmost: bool, acrylic: bool) {
    let wide = |t: &str| -> Vec<u16> { t.encode_utf16().chain(std::iter::once(0)).collect() };
    let pin_label = if z_mode_topmost {
        wide("取消置顶（跟随桌面）\0")
    } else {
        wide("置顶显示\0")
    };
    let backdrop_label = wide("亚克力背景（实验）\0");
    let refresh_label = wide("刷新数据\0");
    let refresh_feed_label = wide("刷新行情/天气\0");
    let stock_label = wide("切换股票\0");
    let open_label = wide("打开数据目录\0");
    let quit_label = wide("退出 GlassDeck\0");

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
        let checked = if z_mode_topmost { MF_CHECKED.0 } else { 0 };
        add(menu, MF_STRING.0 | checked, ID_TOGGLE_PIN, &pin_label);
        let acrylic_checked = if acrylic { MF_CHECKED.0 } else { 0 };
        add(
            menu,
            MF_STRING.0 | acrylic_checked,
            ID_TOGGLE_BACKDROP,
            &backdrop_label,
        );
        add(menu, MF_STRING.0, ID_REFRESH, &refresh_label);
        add(menu, MF_STRING.0, ID_REFRESH_FEED, &refresh_feed_label);
        // 「切换股票」子菜单（Rainmeter StockMenu 同款）
        let Ok(stock_menu) = CreatePopupMenu() else {
            return;
        };
        for (i, (secid, name)) in crate::feed::PRESETS.iter().enumerate() {
            let _ = secid;
            add(
                stock_menu,
                MF_STRING.0,
                ID_STOCK_BASE + i as i32,
                &wide(&format!("{name}\0")),
            );
        }
        let _ = AppendMenuW(
            menu,
            windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS(MF_STRING.0 | MF_POPUP.0),
            stock_menu.0 as usize,
            PCWSTR(stock_label.as_ptr()),
        );
        add(menu, MF_STRING.0, ID_OPEN_DATA_DIR, &open_label);
        // 分隔线：id=0、无文本
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        add(menu, MF_STRING.0, ID_QUIT, &quit_label);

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
                ID_TOGGLE_PIN => MenuCmd::ToggleZMode,
                ID_TOGGLE_BACKDROP => MenuCmd::ToggleBackdrop,
                ID_REFRESH => MenuCmd::Refresh,
                ID_REFRESH_FEED => MenuCmd::RefreshFeed,
                ID_OPEN_DATA_DIR => MenuCmd::OpenDataDir,
                ID_QUIT => MenuCmd::Quit,
                p if p >= ID_STOCK_BASE => {
                    let i = (p - ID_STOCK_BASE) as usize;
                    match crate::feed::PRESETS.get(i) {
                        Some(&(secid, name)) => MenuCmd::PickStock(secid, name),
                        None => return,
                    }
                }
                _ => return,
            };
            PENDING.lock().unwrap().push(cmd);
        }
    }
}
