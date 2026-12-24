//! Win32 平台层——**整个框架唯一允许直接调窗口 API 的模块**。
//!
//! 职责：窗口类/窗口创建、消息泵与 WndProc（把系统消息翻译成引擎可读的
//! 状态：拖动、点击、退出请求、前台/最小化事件）、自实现拖动、桌面 z 序
//! 锚定（Rainmeter OnDesktop 同模型）、Per-Monitor DPI、单实例互斥体、
//! 跨进程唤醒主窗口。
//!
//! 引擎（`super::engine`）只通过本模块暴露的函数与它对话，不直接碰 Win32。
//! WndProc 的命中测试/点击区读 [`super::skins::SKINS`] 的几何定义
//! （尺寸/圆角/标题宽度）——窗口的形状由皮肤声明、平台层执行。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::BLENDFUNCTION;
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, MonitorFromPoint, MonitorFromRect, ScreenToClient, HDC, MONITOR_DEFAULTTONULL,
    MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetCursorPos, GetWindowLongPtrW,
    GetWindowRect, LoadCursorW, MsgWaitForMultipleObjectsEx, PeekMessageW, RegisterClassW,
    SetWindowLongPtrW, SetWindowPos, TranslateMessage, UpdateLayeredWindow, CREATESTRUCTW,
    GWLP_USERDATA, IDC_ARROW, MA_NOACTIVATE, MSG, MSG_WAIT_FOR_MULTIPLE_OBJECTS_EX_FLAGS,
    PM_REMOVE, QS_ALLINPUT, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SW_SHOWNOACTIVATE, ULW_ALPHA, WM_CAPTURECHANGED, WM_CLOSE, WM_CONTEXTMENU, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_MOVE, WM_NCCREATE,
    WM_NCHITTEST, WM_RBUTTONUP, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_POPUP,
};

use super::skins::{self, DRAG_H};
use super::theme::CARD_RADIUS;

pub const WIDGET_CLASS_NAME: &str = "glassdeck_card";

// ================================================================ 进程内共享状态
// 单线程消息循环 + 主循环；静态量 + 原子/Mutex 是刻意的（WndProc 无法携带
// 任意 self，GWLP_USERDATA 只存皮肤索引）。

/// 小组件进程退出请求（主程序经 WM_CLOSE 置位，主循环看到后退出）。
static QUIT: AtomicBool = AtomicBool::new(false);

/// 全部卡片窗口是否已创建完成（创建过程中的 WM_MOVE 不写入持久化）。
static READY: AtomicBool = AtomicBool::new(false);

/// 前台窗口变化标记（EVENT_SYSTEM_FOREGROUND：切窗、Win+D、桌面激活）。
/// 钩子回调只置位；真正的 z 带重排在主循环里做（与 Rainmeter 同模型）。
static FG_EVENT: AtomicBool = AtomicBool::new(false);

/// 有窗口开始最小化（EVENT_SYSTEM_MINIMIZESTART）。Win+D 在动画一开始
/// 就给所有窗口发最小化；这个事件比前台事件早得多，用来提前进入
/// 「过渡期高频重贴」，避免显示桌面动画中途把 Progman 抬到卡片上面。
static MIN_EVENT: AtomicBool = AtomicBool::new(false);

/// 用户碰过卡片（左/右键、滚轮）。高性能模式靠它决定什么时候补一帧：
/// 数据更新只进内存，不主动重绘；用户点一下/滚一下才用最新数据重绘。
static INTERACT: AtomicBool = AtomicBool::new(false);

/// Win+D / 显示桌面动画期间：系统会把顶层窗口按动画轨迹物理挪动，
/// 这既造成肉眼闪动，又会通过 WM_MOVE 污染位置持久化。
/// 这期间拦掉一切外部移动（用户拖动除外），由主循环在动画结束后清零。
static SHELL_TRANSITION: AtomicBool = AtomicBool::new(false);

/// 拖动/移动后待落盘的位置：(皮肤索引, 物理屏幕坐标)。
/// 平台层不关心具体是哪块皮肤——引擎按 `SKINS[index].id` 写入持久化。
static MOVED: Mutex<Vec<(usize, (i32, i32))>> = Mutex::new(Vec::new());

/// 壁纸/显示器配置变化（WM_SETTINGCHANGE(SPI_SETDESKWALLPAPER) /
/// WM_DISPLAYCHANGE 广播）：引擎取走后立即重抓壁纸底图。
static BACKDROP_DIRTY: AtomicBool = AtomicBool::new(false);

/// 取走「壁纸底图需要重抓」标志。
pub fn take_backdrop_dirty() -> bool {
    BACKDROP_DIRTY.swap(false, Ordering::Relaxed)
}

/// 悬停在卡片上的滚轮滚动量（正值 = 上滚）。引擎取出后交给皮肤语义
/// （行情卡：切 分时↔日K）。Windows「滚动非活动窗口」开启时（Win10
/// 1803+ 默认开），无焦点卡片也能收到 WM_MOUSEWHEEL。
static WHEEL: Mutex<Vec<(usize, i32)>> = Mutex::new(Vec::new());

/// 跨显示器 DPI 变化待处理项：(皮肤索引, 建议物理尺寸 (w, h))。
///
/// `WM_DPICHANGED` 在 WndProc 里**只入队、不调用 DefWindowProc**：默认处理会
/// 立刻把窗口改成建议尺寸，但卡片的 DIB/渲染目标仍是旧尺寸——跨屏瞬间卡片
/// 内容被裁切，右下角还会残留旧尺寸的模糊底图框。引擎重建渲染目标后调用
/// `UpdateLayeredWindow`（尺寸随新缓冲、位置保持当前拖动位置）一次性修正。
static DPI_RESIZES: Mutex<Vec<(usize, (i32, i32))>> = Mutex::new(Vec::new());

/// 取走待处理的跨屏 DPI 变化（引擎在消息泵之后调用）。
pub fn take_dpi_resizes() -> Vec<(usize, (i32, i32))> {
    std::mem::take(&mut DPI_RESIZES.lock().unwrap())
}

/// 取走本轮全部滚轮事件（皮肤索引, 滚动量）。
pub fn take_wheel_events() -> Vec<(usize, i32)> {
    std::mem::take(&mut WHEEL.lock().unwrap())
}

#[derive(Clone, Copy)]
struct DragState {
    hwnd: HWND,
    start_screen: (i32, i32),
    start_win: (i32, i32),
    moved: bool,
}
unsafe impl Send for DragState {}

static DRAG: Mutex<Option<DragState>> = Mutex::new(None);

// ================================================================ 引擎侧接口

/// 单实例：命名互斥体。进程退出自动释放，崩溃不会挡下次启动。
/// 拿到句柄 = 本实例存活（句柄故意泄漏到进程结束）。
pub fn acquire_single_instance() -> bool {
    unsafe {
        let name: Vec<u16> = "Local\\glassdeck_singleton"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        match CreateMutexW(None, false, PCWSTR(name.as_ptr())) {
            Ok(h) => {
                if windows::Win32::Foundation::GetLastError()
                    == windows::Win32::Foundation::ERROR_ALREADY_EXISTS
                {
                    let _ = windows::Win32::Foundation::CloseHandle(h);
                    false
                } else {
                    true
                }
            }
            Err(_) => false,
        }
    }
}

pub fn register_class() -> bool {
    register_one_class(WIDGET_CLASS_NAME)
}

fn register_one_class(name: &str) -> bool {
    unsafe {
        let class_name: Vec<u16> = format!("{name}\0").encode_utf16().collect();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(widget_wndproc),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hInstance: windows::Win32::Foundation::HINSTANCE(
                GetModuleHandleW(None)
                    .map(|m| m.0)
                    .unwrap_or(std::ptr::null_mut()),
            ),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc) != 0
    }
}

/// 安装前台窗口监听。采用与 Rainmeter 相同的思路：桌面组件不做 owner
/// 绑定（owner 会让卡片随 Progman 在前台切换时被联动抬升，表现为
/// 「切回窗口时卡片短暂盖在上面」）；改为在每次前台变化时立即把卡片
/// 重新贴到桌面锚点之上，过程只花一次 SetWindowPos。
pub fn install_foreground_watch() {
    use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZESTART,
        WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
    };
    unsafe extern "system" fn on_shell_event(
        _hook: HWINEVENTHOOK,
        event: u32,
        _hwnd: windows_sys::Win32::Foundation::HWND,
        idobject: i32,
        _idchild: i32,
        _thread: u32,
        _time: u32,
    ) {
        if idobject != 0 {
            return;
        }
        if event == EVENT_SYSTEM_FOREGROUND {
            FG_EVENT.store(true, Ordering::Relaxed);
            SHELL_TRANSITION.store(true, Ordering::Relaxed);
        } else if event == EVENT_SYSTEM_MINIMIZESTART {
            MIN_EVENT.store(true, Ordering::Relaxed);
            SHELL_TRANSITION.store(true, Ordering::Relaxed);
        }
    }
    unsafe {
        // 句柄持有到进程结束即可；out-of-context 回调在主循环泵消息时送达。
        let _fg_hook = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            std::ptr::null_mut(),
            Some(on_shell_event),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        // Win+D 的早期信号（所有窗口被要求最小化）。
        let _min_hook = SetWinEventHook(
            EVENT_SYSTEM_MINIMIZESTART,
            EVENT_SYSTEM_MINIMIZEEND,
            std::ptr::null_mut(),
            Some(on_shell_event),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
    }
}

/// 创建一张卡片的顶层分层窗口（物理像素；Z 序由引擎维护）。
/// 窗口标题用皮肤名字（调试/悬停提示可读）；`GWLP_USERDATA` 存皮肤索引。
///
/// 逐像素 alpha 由 `UpdateLayeredWindow` 呈现（`render` 模块）；亚克力效果
/// 不依赖 DWM（本机远程/虚拟显示器会话里系统背板不生效），而是由
/// `backdrop` 模块把卡片背后的壁纸模糊后垫在内容下层。
pub fn create_card_window(
    index: usize,
    title: &str,
    screen_pos: (i32, i32),
    w: i32,
    h: i32,
) -> Option<HWND> {
    unsafe {
        let ex_style = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let module_hinstance = windows::Win32::Foundation::HINSTANCE(
            GetModuleHandleW(None)
                .map(|m| m.0)
                .unwrap_or(std::ptr::null_mut()),
        );
        let class_name: Vec<u16> = format!("{WIDGET_CLASS_NAME}\0").encode_utf16().collect();
        let window_title: Vec<u16> = format!("{title}\0").encode_utf16().collect();
        let (px, py) = screen_pos;
        match CreateWindowExW(
            ex_style,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(window_title.as_ptr()),
            WS_POPUP,
            px,
            py,
            w,
            h,
            None,
            None,
            Some(module_hinstance),
            Some(index as *const core::ffi::c_void),
        ) {
            Ok(h) => Some(h),
            Err(e) => {
                eprintln!("platform: card window create failed: {e:?}");
                None
            }
        }
        // 不做 owner 绑定（Rainmeter 的 OnDesktop 也不做）：owner 关系会随着
        // Progman 的前台切换把卡片一起抬升，表现为切回窗口时卡片短暂盖在窗口上。
        // 桌面层级改由引擎主循环里的「前台事件 → 重新贴到桌面锚点之上」维护。
    }
}

/// 销毁卡片窗口。渲染目标创建失败时由引擎回收。
pub fn destroy_window(hwnd: HWND) {
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
    }
}

pub fn pump_messages() {
    unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

pub fn quit_requested() -> bool {
    QUIT.load(Ordering::Relaxed)
}

pub fn set_ready() {
    READY.store(true, Ordering::Relaxed);
}

pub fn take_fg_event() -> bool {
    FG_EVENT.swap(false, Ordering::Relaxed)
}

pub fn take_min_event() -> bool {
    MIN_EVENT.swap(false, Ordering::Relaxed)
}

/// 取走“用户碰过卡片”的标记（高性能模式下一次点击补一帧）。
pub fn take_interact() -> bool {
    INTERACT.swap(false, Ordering::Relaxed)
}

pub fn clear_shell_transition() {
    SHELL_TRANSITION.store(false, Ordering::Relaxed);
}

/// 取走待落盘的拖动位置（引擎按皮肤 id 落盘）。
pub fn take_moved() -> Vec<(usize, (i32, i32))> {
    std::mem::take(&mut MOVED.lock().unwrap())
}

// 层级模式不再在平台层留镜像：每卡层级偏好由引擎维护、菜单勾选态读存档
// （见 `context_menu::popup` 与 `app` 的 z_modes 表）。

/// 新版本替代旧版本的优雅退役握手（ vigorhub/src/instance.rs 同款思路）：
///
/// 1. 枚举顶层窗口，找出类名为 `glassdeck_card`、归属进程 exe 与当前
///    glassdeck.exe **路径不同**的旧版本组件进程；同路径不动（单实例
///    互斥体本来就会拦住双开）；
/// 2. 对它们 `PostMessageW(WM_CLOSE)`——WndProc 只置退出位，主循环正常
///    收尾（窗口销毁、DirectComposition 目标释放），不是 TerminateProcess；
/// 3. 每个旧进程最多等 5 秒确认真的退出，超时放弃（不硬杀）。
///
/// 必须在 `acquire_single_instance()` **之前**调用：旧实例还握着互斥体，
/// 不先请走它，新版本会直接被单实例检查挡掉。
pub fn retire_legacy_instances() {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{CloseHandle, LPARAM};
    use windows::Win32::System::Threading::{
        GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, WaitForSingleObject,
        PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindowThreadProcessId, PostMessageW, WM_CLOSE,
    };

    unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let out = unsafe { &mut *(lparam.0 as *mut Vec<(HWND, u32)>) };
        let mut buf = [0u16; 32];
        let n = unsafe { GetClassNameW(hwnd, &mut buf) };
        if n <= 0 || String::from_utf16_lossy(&buf[..n as usize]) != WIDGET_CLASS_NAME {
            return BOOL(1);
        }
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid != 0 {
            out.push((hwnd, pid));
        }
        BOOL(1) // TRUE：继续枚举
    }

    let Ok(current) = std::env::current_exe() else {
        return;
    };
    let current = norm_path(&current.to_string_lossy());
    let self_pid = unsafe { GetCurrentProcessId() };

    let mut hits: Vec<(HWND, u32)> = Vec::new();
    unsafe {
        let _ = EnumWindows(
            Some(collect),
            LPARAM(&mut hits as *mut Vec<(HWND, u32)> as isize),
        );
    }

    let mut pids: Vec<u32> = Vec::new();
    for (hwnd, pid) in hits {
        if pid == self_pid || pids.contains(&pid) {
            continue;
        }
        if let Some(path) = process_image_path(pid) {
            if norm_path(&path) != current {
                // 路径不同 = 版本化目录里的旧版本；请它走干净退出链路
                unsafe {
                    let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                pids.push(pid);
            }
        }
    }
    if pids.is_empty() {
        return;
    }

    for pid in pids {
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) };
        let Ok(handle) = handle else {
            continue; // 进程已经退出，或无权访问——都算收尾完成
        };
        // 最多 5 秒；宁可新实例晚点起，也不硬杀旧进程
        let _ = unsafe { WaitForSingleObject(handle, 5000) };
        unsafe {
            let _ = CloseHandle(handle);
        }
    }

    /// 读进程 exe 完整路径（失败一律 None，不猜测）。
    fn process_image_path(pid: u32) -> Option<String> {
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) };
        let Ok(handle) = handle else {
            return None;
        };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = unsafe {
            QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_WIN32,
                windows::core::PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
        };
        unsafe {
            let _ = CloseHandle(handle);
        }
        if ok.is_ok() && len as usize <= buf.len() {
            Some(String::from_utf16_lossy(&buf[..len as usize]))
        } else {
            None
        }
    }

    fn norm_path(p: &str) -> String {
        let p = p.replace('/', "\\");
        p.strip_prefix("\\\\?\\").unwrap_or(&p).to_ascii_lowercase()
    }
}

/// 把取走的位置放回队列（引擎判定暂不落盘时用）。
pub fn return_moved(items: Vec<(usize, (i32, i32))>) {
    MOVED.lock().unwrap().extend(items);
}

pub fn is_dragging() -> bool {
    DRAG.lock().unwrap().is_some()
}

// ================================================================ DPI / 显示器

/// 某屏幕坐标所在显示器的真实 DPI 缩放（Per-Monitor-V2）。
/// 只用物理坐标问系统（MonitorFromPoint + GetDpiForMonitor 的有效 DPI），
/// 不依赖进程的虚拟化状态，跨混合缩放显示器都准确。
pub fn scale_at(x: i32, y: i32) -> f32 {
    let pt = POINT { x, y };
    let mon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY) };
    let (mut dx, mut dy) = (96u32, 96u32);
    let _ = unsafe {
        windows::Win32::UI::HiDpi::GetDpiForMonitor(
            mon,
            windows::Win32::UI::HiDpi::MONITOR_DPI_TYPE(0), /* MDT_EFFECTIVE_DPI */
            &mut dx,
            &mut dy,
        )
    };
    dx as f32 / 96.0
}

/// 窗口所在显示器的缩放（命中/点击区/持久化换算用）。
pub fn win_scale(hwnd: HWND) -> f32 {
    unsafe {
        let d = windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd);
        if d >= 96 {
            d as f32 / 96.0
        } else {
            1.0
        }
    }
}

/// 窗口所在显示器的 DPI（渲染坐标映射用）。
pub fn window_dpi(hwnd: HWND) -> u32 {
    unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd).max(96) }
}

/// 分层窗口呈现（预乘 alpha BGRA）。render 层准备好 DIB 后调用这里。
pub fn present_layered(hwnd: HWND, mem_dc: HDC, screen_dc: HDC, w: i32, h: i32) {
    use windows::Win32::Foundation::{COLORREF, SIZE};
    let size = SIZE { cx: w, cy: h };
    let src = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: 0, // AC_SRC_OVER
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: 1, // AC_SRC_ALPHA
    };
    if let Err(e) = unsafe {
        UpdateLayeredWindow(
            hwnd,
            Some(screen_dc),
            None,
            Some(&size),
            Some(mem_dc),
            Some(&src),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        )
    } {
        eprintln!("platform present: UpdateLayeredWindow failed: {e:?}");
    }
}

/// 显示卡片窗口（不抢焦点）。
pub fn show_window(hwnd: HWND) {
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
}

/// 隐藏卡片窗口（不销毁；[`show_window`] 恢复）。
pub fn hide_window(hwnd: HWND) {
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::SW_HIDE,
        );
    }
}

/// Windows 系统代理（HKCU Internet Settings，ProxyEnable=1 且 ProxyServer 非空）。
///
/// 本机没有直连出口（百度/QQ/中国天气网直连都连不上），feed 的 ureq 必须复用
/// 用户已经开着的系统代理；没有代理时返回 None，调用方直连。
pub fn system_proxy_url() -> Option<String> {
    use windows_sys::Win32::System::Registry::{
        RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    let subkey = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings");
    let enable_name = wide("ProxyEnable");
    let server_name = wide("ProxyServer");

    let mut enable: u32 = 0;
    let mut size: u32 = 4;
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            enable_name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            &mut enable as *mut _ as *mut core::ffi::c_void,
            &mut size,
        )
    };
    if rc != 0 || enable == 0 {
        return None;
    }

    let mut buf = [0u16; 512];
    let mut size = (buf.len() * 2) as u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            server_name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut core::ffi::c_void,
            &mut size,
        )
    };
    if rc != 0 {
        return None;
    }
    let len = (size as usize / 2).saturating_sub(1);
    let raw = String::from_utf16_lossy(&buf[..len]).trim().to_string();
    if raw.is_empty() {
        return None;
    }
    // "host:port" 或 "http=host:port;https=host:port"。
    let server = raw
        .split(';')
        .find_map(|part| {
            let p = part.trim();
            if let Some(v) = p.strip_prefix("https=") {
                Some(v)
            } else if let Some(v) = p.strip_prefix("http=") {
                Some(v)
            } else if !p.contains('=') {
                Some(p)
            } else {
                None
            }
        })
        .unwrap_or(raw.as_str());
    if server.is_empty() {
        None
    } else if server.contains("://") {
        Some(server.to_string())
    } else {
        Some(format!("http://{server}"))
    }
}

/// 窗口当前所在显示器（HMONITOR 句柄）。
pub fn monitor_of(hwnd: HWND) -> Option<isize> {
    use windows::Win32::Graphics::Gdi::{MonitorFromWindow, MONITOR_DEFAULTTONEAREST};
    let mon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    (!mon.0.is_null()).then_some(mon.0 as isize)
}

/// 窗口矩形是否覆盖了显示器的完整 bounds（不是 workArea）。
fn rect_covers_monitor(window: &RECT, monitor: &RECT) -> bool {
    const TOLERANCE: i32 = 2;
    (window.left - monitor.left).abs() <= TOLERANCE
        && (window.top - monitor.top).abs() <= TOLERANCE
        && (window.right - monitor.right).abs() <= TOLERANCE
        && (window.bottom - monitor.bottom).abs() <= TOLERANCE
}

/// 前台是否有全屏应用；返回它所在的显示器。
///
/// 判据：前台窗口不是桌面/任务栏/PecoFence/我们自己的卡片；没有标题栏
/// （`WS_CAPTION`，排除普通最大化窗口）；窗口矩形覆盖所在显示器的完整
/// bounds（不是 workArea）。游戏 / 全屏视频都会命中。
///
/// 用途：全屏时把该显示器的桌面卡片藏起来。亚克力/分层窗口即使被游戏
/// 盖住，DWM 仍可能继续合成，核显上就是白抢 GPU 和带宽；隐藏后退出全屏
/// 再恢复（见 `app::run` 的主循环）。
pub fn fullscreen_app_monitor() -> Option<isize> {
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClassNameW, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect, GWL_STYLE,
        WS_CAPTION,
    };

    let fg = unsafe { GetForegroundWindow() };
    if fg.is_invalid() {
        return None;
    }

    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(fg, &mut buf) };
    if n > 0 {
        let class = String::from_utf16_lossy(&buf[..n as usize]);
        if class == WIDGET_CLASS_NAME
            || class.starts_with("PecoFence.")
            || matches!(
                class.as_str(),
                "Progman" | "WorkerW" | "Shell_TrayWnd" | "Windows.UI.Core.CoreWindow"
            )
        {
            return None;
        }
    }

    // 普通最大化窗口带标题栏，只覆盖 workArea；全屏游戏/视频通常没有。
    let style = unsafe { GetWindowLongPtrW(fg, GWL_STYLE) } as u32;
    if style & WS_CAPTION.0 != 0 {
        return None;
    }

    let mut wr = RECT::default();
    if unsafe { GetWindowRect(fg, &mut wr) }.is_err() {
        return None;
    }
    let mon = unsafe { MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST) };
    if mon.0.is_null() {
        return None;
    }
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        rcMonitor: RECT::default(),
        rcWork: RECT::default(),
        dwFlags: 0,
    };
    if !unsafe { GetMonitorInfoW(mon, &mut mi) }.as_bool() {
        return None;
    }
    if rect_covers_monitor(&wr, &mi.rcMonitor) {
        Some(mon.0 as isize)
    } else {
        None
    }
}

/// 空闲等待：有消息（含 WinEvent 回调）立即唤醒，超时兜底。
pub fn wait_message(timeout_ms: u32) {
    unsafe {
        let _ = MsgWaitForMultipleObjectsEx(
            None,
            timeout_ms,
            QS_ALLINPUT,
            MSG_WAIT_FOR_MULTIPLE_OBJECTS_EX_FLAGS(0),
        );
    }
}

// ================================================================ WndProc

unsafe extern "system" fn widget_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = lparam.0 as *const CREATESTRUCTW;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, unsafe { (*cs).lpCreateParams }
            as isize);
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let idx = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
    match msg {
        WM_NCHITTEST => {
            if idx < 0 {
                return LRESULT(-1); // HTTRANSPARENT
            }
            let idx = idx as usize;
            let Some(spec) = skins::SKINS.get(idx) else {
                return LRESULT(-1);
            };
            // lParam = 屏幕坐标；转客户区（物理像素）
            let mut pt = POINT {
                x: (lparam.0 & 0xFFFF) as i16 as i32,
                y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            };
            let _ = ScreenToClient(hwnd, &mut pt);
            // 几何由皮肤定义 + 本窗 DPI 推出（物理像素），平台层不维护索引表
            let s = win_scale(hwnd);
            let (wf, hf) = (spec.size.0 * s, spec.size.1 * s);
            let r = CARD_RADIUS * s;
            let x = pt.x as f32;
            let y = pt.y as f32;
            let inside = if x < r && y < r {
                (x - r).powi(2) + (y - r).powi(2) <= r * r
            } else if x > wf - r && y < r {
                (x - (wf - r)).powi(2) + (y - r).powi(2) <= r * r
            } else if x < r && y > hf - r {
                (x - r).powi(2) + (y - (hf - r)).powi(2) <= r * r
            } else if x > wf - r && y > hf - r {
                (x - (wf - r)).powi(2) + (y - (hf - r)).powi(2) <= r * r
            } else {
                x >= 0.0 && y >= 0.0 && x < wf && y < hf
            };
            if inside {
                LRESULT(1) // HTCLIENT
            } else {
                LRESULT(-1) // HTTRANSPARENT
            }
        }
        WM_LBUTTONDOWN => {
            INTERACT.store(true, Ordering::Relaxed);
            if idx >= 0 {
                // WM_MOUSE 消息的 lParam 是**客户区坐标**：ClientToScreen
                // 换算成按下时刻的屏幕坐标（拖动位移的基准点）。
                let mut pt = POINT {
                    x: (lparam.0 & 0xFFFF) as i16 as i32,
                    y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
                };
                let _ = ClientToScreen(hwnd, &mut pt);
                let mut wr = RECT::default();
                let _ = GetWindowRect(hwnd, &mut wr);
                *DRAG.lock().unwrap() = Some(DragState {
                    hwnd,
                    start_screen: (pt.x, pt.y),
                    start_win: (wr.left, wr.top),
                    moved: false,
                });
                let _ = SetCapture(hwnd);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            // 手动拖动：按住时随鼠标移动窗口（鼠标事件绝不漏给桌面图标层）。
            //
            // 注意：SetWindowPos 会**同步重入 wndproc**（WM_WINDOWPOSCHANGING
            // 分支也要拿 DRAG 锁）——绝不能在持有 DRAG 锁时移动窗口，否则
            // 同线程重入非重入 Mutex 直接死锁（实测：拖一下就整个线程冻死）。
            // 做法：拷出状态 → 放锁 → 移动 → 再短暂加锁回写。
            let drag_now = *DRAG.lock().unwrap(); // Copy；锁在本句末释放
            if let Some(mut drag) = drag_now {
                if drag.hwnd == hwnd && (wparam.0 & 0x0001) != 0 {
                    let mut pt = POINT {
                        x: (lparam.0 & 0xFFFF) as i16 as i32,
                        y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
                    };
                    let _ = ClientToScreen(hwnd, &mut pt);
                    let (dx, dy) = (pt.x - drag.start_screen.0, pt.y - drag.start_screen.1);
                    if dx.abs() > 3 || dy.abs() > 3 {
                        drag.moved = true;
                    }
                    if drag.moved {
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            drag.start_win.0 + dx,
                            drag.start_win.1 + dy,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER,
                        );
                    }
                    *DRAG.lock().unwrap() = Some(drag);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            INTERACT.store(true, Ordering::Relaxed);
            let drag = DRAG.lock().unwrap().take();
            if let Some(drag) = drag {
                if drag.hwnd == hwnd {
                    let _ = ReleaseCapture();
                    // 以拖动结束时的真实窗口矩形为准写入位置缓存（逻辑坐标）。
                    // WM_MOVE 序列在系统动画/中间态下可能留下临时坐标，
                    // 主动查询 GetWindowRect 是最可靠的兜底（测试实测踩过）。
                    if drag.moved && idx >= 0 {
                        let mut fr = RECT::default();
                        let _ = GetWindowRect(hwnd, &mut fr);
                        let mut q = MOVED.lock().unwrap();
                        q.retain(|(i, _)| *i != idx as usize);
                        q.push((idx as usize, (fr.left, fr.top)));
                    }
                    if !drag.moved && idx >= 0 {
                        // 没有拖动 = 点击：标题区域唤醒主窗口（物理像素换算）
                        let mut p = POINT::default();
                        let _ = GetCursorPos(&mut p);
                        let _ = ScreenToClient(hwnd, &mut p);
                        let s = win_scale(hwnd);
                        let title_w = skins::SKINS
                            .get(idx as usize)
                            .map(|sp| sp.title_click_w)
                            .unwrap_or(0.0)
                            * s;
                        if p.y >= 0
                            && (p.y as f32) < DRAG_H * s
                            && p.x >= 0
                            && (p.x as f32) <= title_w
                        {
                            launch_host();
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            let _ = DRAG.lock().unwrap().take();
            LRESULT(0)
        }
        // 主程序请求退出（widget_host::kill_strays 发 WM_CLOSE）
        WM_CLOSE => {
            QUIT.store(true, Ordering::Relaxed);
            LRESULT(0)
        }
        // 「显示桌面 / Win+D」会向窗口发最小化命令：拒绝，位置就不会被动。
        windows::Win32::UI::WindowsAndMessaging::WM_SYSCOMMAND if (wparam.0 & 0xFFF0) == 0xF020 =>
        // SC_MINIMIZE
        {
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEWHEEL => {
            // 高字 = 滚动量（120 的倍数）。只入队，语义由引擎/皮肤决定。
            INTERACT.store(true, Ordering::Relaxed);
            let delta = (wparam.0 >> 16) as u16 as i16 as i32;
            WHEEL.lock().unwrap().push((idx.max(0) as usize, delta));
            LRESULT(0)
        }
        WM_RBUTTONUP | WM_CONTEXTMENU => {
            // 右键菜单：弹出即阻塞（内部泵消息），选中项进 context_menu 队列，
            // 引擎主循环执行。菜单内容按被右键的那张卡片生成（idx = 皮肤索引）。
            // 统一用光标的屏幕坐标（WM_CONTEXTMENU 的 lparam 可能是 -1 =
            // 键盘菜单键触发）。
            INTERACT.store(true, Ordering::Relaxed);
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            super::context_menu::popup(hwnd, pt.x, pt.y, idx.max(0) as usize);
            LRESULT(0)
        }
        // 壁纸/显示器配置变化：标记引擎重抓底图（避免按固定周期轮询截图）。
        windows::Win32::UI::WindowsAndMessaging::WM_SETTINGCHANGE => {
            // SPI_SETDESKWALLPAPER = 0x0014；其它设置变更忽略。
            if wparam.0 == 0x0014 {
                BACKDROP_DIRTY.store(true, Ordering::Relaxed);
            }
            LRESULT(0)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_DISPLAYCHANGE => {
            BACKDROP_DIRTY.store(true, Ordering::Relaxed);
            LRESULT(0)
        }
        // 拦截非用户驱动的外部移动：① Win+D / 桌面动画期间一律拦
        // （否则卡片会被动画轨迹物理挪走并闪动）；② 平时只拦会被挪出
        // 所有显示器的位置（实测动画会把窗口塞进显示器间隙）。
        windows::Win32::UI::WindowsAndMessaging::WM_WINDOWPOSCHANGING => {
            let wp = lparam.0 as *mut windows::Win32::UI::WindowsAndMessaging::WINDOWPOS;
            if !wp.is_null()
                && READY.load(Ordering::Relaxed)
                && DRAG.lock().unwrap().map(|d| d.hwnd) != Some(hwnd)
                && (unsafe { (*wp).flags } & windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE).0
                    == 0
            // SWP_NOMOVE 未置位 = 要挪
            {
                let mut block = SHELL_TRANSITION.load(Ordering::Relaxed);
                let (nx, ny) = unsafe { ((*wp).x, (*wp).y) };
                if !block {
                    let mut cur = RECT::default();
                    let _ = GetWindowRect(hwnd, &mut cur);
                    let (cw, ch) = (cur.right - cur.left, cur.bottom - cur.top);
                    let rc = RECT {
                        left: nx,
                        top: ny,
                        right: nx + cw,
                        bottom: ny + ch,
                    };
                    let mon = unsafe { MonitorFromRect(&rc, MONITOR_DEFAULTTONULL) };
                    block = mon.is_invalid();
                }
                if block {
                    eprintln!("platform: blocked external move to ({nx},{ny})");
                    unsafe {
                        (*wp).flags =
                            (*wp).flags | windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE;
                    }
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_MOVE => {
            // 只有用户拖动才记录位置。系统动画/Win+D 也会发 WM_MOVE，
            // 若不过滤会把动画中间坐标写进 widget_pos.json（实测踩过）。
            // 拖动结束时的最终位置由 WM_LBUTTONUP 统一写入。
            if idx >= 0
                && READY.load(Ordering::Relaxed)
                && DRAG.lock().unwrap().map(|d| d.hwnd) == Some(hwnd)
            {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let mut q = MOVED.lock().unwrap();
                q.retain(|(i, _)| *i != idx as usize);
                q.push((idx as usize, (x, y)));
            }
            LRESULT(0)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_DPICHANGED => {
            // 跨屏 DPI 变化：只记录建议尺寸，交给引擎重建渲染目标后再呈现。
            // 绝不能走 DefWindowProc：它会立即把窗口改成建议矩形，而卡片的
            // DIB 仍是旧尺寸 → 内容裁切、右下角残留旧尺寸的模糊底图框。
            let dpi = (wparam.0 & 0xFFFF) as u32;
            if idx >= 0 && lparam.0 != 0 {
                let rc = unsafe { &*(lparam.0 as *const RECT) };
                let (w, h) = ((rc.right - rc.left).max(1), (rc.bottom - rc.top).max(1));
                DPI_RESIZES.lock().unwrap().push((idx as usize, (w, h)));
                eprintln!("platform: dpi change idx={idx} -> {dpi} dpi, queue {w}x{h}");
                LRESULT(0)
            } else {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

// ================================================================ 桌面锚点

/// 桌面层 Z 锚点：找 Progman（有 SHELLDLL_DefView 子窗口的顶层窗口）。
/// 卡片是顶层分层窗口，只需要把 Progman 排到卡片后面来获得
/// 「紧贴桌面之上、被普通窗口覆盖」的层级。
pub fn find_desktop_anchor() -> Option<isize> {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, FindWindowExW, FindWindowW};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe {
        let mut shell_layer: HWND = std::ptr::null_mut();
        unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> i32 {
            let out = unsafe { &mut *(lparam as *mut HWND) };
            let name = "SHELLDLL_DefView\0".encode_utf16().collect::<Vec<u16>>();
            let dv = FindWindowExW(hwnd, std::ptr::null_mut(), name.as_ptr(), std::ptr::null());
            if !dv.is_null() {
                *out = hwnd;
                return 0;
            }
            1
        }
        EnumWindows(Some(collect), &mut shell_layer as *mut HWND as isize);
        let progman = if shell_layer.is_null() {
            let name = wide("Progman");
            FindWindowW(name.as_ptr(), std::ptr::null())
        } else {
            shell_layer
        };
        if progman.is_null() {
            return None;
        }
        Some(progman as isize)
    }
}

/// 本进程全部卡片窗口句柄（按类名找）。
fn find_card_hwnds() -> Vec<isize> {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindowThreadProcessId,
    };
    let mut out: Vec<isize> = Vec::new();
    unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> i32 {
        let out = unsafe { &mut *(lparam as *mut Vec<isize>) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid != 0 && pid == unsafe { GetCurrentProcessId() } {
            let mut buf = [0u16; 32];
            let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
            if n > 0 && String::from_utf16_lossy(&buf[..n as usize]) == WIDGET_CLASS_NAME {
                out.push(hwnd as isize);
            }
        }
        1
    }
    unsafe {
        EnumWindows(Some(collect), &mut out as *mut Vec<isize> as isize);
    }
    out
}

/// 存活卡片窗口数（引擎的窗口丢失检测用）。
pub fn card_window_count() -> usize {
    find_card_hwnds().len()
}

/// PecoFence 桌面栅栏块里的窗口类（Fence/GrabEdge/Shadow/Sentinel）。
fn is_pecofence_window_class(class: &str) -> bool {
    matches!(
        class,
        "PecoFence.Fence"
            | "PecoFence.GrabEdge"
            | "PecoFence.Shadow"
            | "PecoFence.Sentinel"
    )
}

/// PecoFence 栅栏块最上层的可见窗口（EnumWindows 自上而下，第一个命中）。
///
/// PecoFence 的锚定模型（anchor.rs::first_intruder）要求它自己的窗口形成
/// 紧贴桌面 host 的连续块：从 host 往上走，任何夹在中间的可见窗口都算侵入，
/// 会把栅栏重新抬到它上面。所以 GlassDeck 卡片不能插到栅栏下面——那必然
/// 落在 host 和栅栏块之间，会被周期检查顶回来。唯一稳定的位置是整块栅栏
/// 的**上方**；这个函数返回块顶，供放置逻辑把卡片插到它上面。
fn find_pecofence_block_top() -> Option<isize> {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, IsWindowVisible,
    };

    let mut top: isize = 0;
    unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> i32 {
        let top = unsafe { &mut *(lparam as *mut isize) };
        if unsafe { IsWindowVisible(hwnd) } == 0 {
            return 1;
        }
        let mut buf = [0u16; 64];
        let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if n > 0 && is_pecofence_window_class(&String::from_utf16_lossy(&buf[..n as usize])) {
            *top = hwnd as isize;
            return 0; // 自上而下，第一个就是块顶
        }
        1
    }
    unsafe {
        EnumWindows(Some(collect), &mut top as *mut isize as isize);
    }
    (top != 0).then_some(top)
}

/// 当前全部顶层窗口的 z 序（自上而下）。
fn top_level_order() -> Vec<isize> {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::EnumWindows;

    let mut out: Vec<isize> = Vec::new();
    unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> i32 {
        let out = unsafe { &mut *(lparam as *mut Vec<isize>) };
        out.push(hwnd as isize);
        1
    }
    unsafe {
        EnumWindows(Some(collect), &mut out as *mut Vec<isize> as isize);
    }
    out
}

/// 把**指定**卡片放到「桌面正上方」（每卡层级：topmost 卡片不参与）。
///
/// `desktop` 是要回到桌面带的卡片句柄；`all_cards` 是全部卡片句柄
/// （含 topmost 卡片）——找边界时要跳过它们，否则可能把边界判成一张
/// topmost 卡：把桌面卡插到 topmost 卡后面会连它一起变成置顶。
///
/// 旧实现只做 `SetWindowPos(host, card)`（把锚点挪到卡片下面），
/// 隐含假设卡片本来就在普通窗口之下。Win+D 连按两次时，系统还原窗口
/// 会把无 owner、又拒绝最小化的卡片留在最上层；此时只挪锚点完全不改变
/// 卡片相对普通窗口的 z 序，表现为组件盖在恢复后的最大化窗口上。
pub fn place_above_desktop(host: isize, desktop: &[isize], all_cards: &[isize]) {
    use windows::Win32::Foundation::HWND as WHwnd;
    use windows::Win32::UI::WindowsAndMessaging::{GetWindow, GW_HWNDPREV, HWND_BOTTOM};
    if host == 0 || desktop.is_empty() {
        return;
    }
    let host = WHwnd(host as *mut core::ffi::c_void);
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
    let cards: Vec<WHwnd> = desktop
        .iter()
        .map(|&h| WHwnd(h as *mut core::ffi::c_void))
        .collect();
    let all: Vec<WHwnd> = all_cards
        .iter()
        .map(|&h| WHwnd(h as *mut core::ffi::c_void))
        .collect();
    unsafe {
        // ① 先把所有桌面带卡片沉到 HWND_BOTTOM「清场」。
        // 这一步是上次修复遗漏的关键：如果卡片已经被 Win+D 系统抬到最上层，
        // 只在循环外取一次边界就重排，卡片自己可能正是那个边界，
        // 结果怎么挪都还在普通窗口上面。全部沉底后 z 序才是干净的。
        for &h in &cards {
            let _ = SetWindowPos(h, Some(HWND_BOTTOM), 0, 0, 0, 0, flags);
        }
        let _ = SetWindowPos(host, Some(HWND_BOTTOM), 0, 0, 0, 0, flags);

        // ② 锚点之上紧邻的窗口 = z 序最底层的普通窗口（跳过全部卡片窗口，
        //    包括 topmost 卡，理由见函数注释）。
        // 方向必须是 GW_HWNDPREV（Z 序中在 host 之上的那个）；
        // 上次误用 GW_HWNDNEXT 拿到的是锚点下面/壁纸层，卡片因此没被压下去。
        let mut boundary = GetWindow(host, GW_HWNDPREV).unwrap_or_default();
        while !boundary.is_invalid() && all.contains(&boundary) {
            boundary = GetWindow(boundary, GW_HWNDPREV).unwrap_or_default();
        }

        // ③ 依次把卡片插到边界之下：第一张贴在 boundary 后面，
        // 后续每张贴在前一张后面，最终顺序 boundary > card1 > ... > cardN > host。
        // 本机顶层卡片不能直接用 HWND_BOTTOM 定位（会沉到壁纸下不可见），
        // 所以借锚点 + 边界来放。
        let mut prev = boundary;
        for &h in &cards {
            if !prev.is_invalid() && prev != h {
                let _ = SetWindowPos(h, Some(prev), 0, 0, 0, 0, flags);
            }
            prev = h;
        }
        let _ = SetWindowPos(host, Some(prev), 0, 0, 0, 0, flags);

        // ④ PecoFence 共存：它的锚定检查要求自己的栅栏块紧贴桌面 host，
        //    任何夹在 host 和栅栏块之间的可见窗口都会被当成侵入并触发重排。
        //    所以卡片不能放到栅栏下面（那必然在 host 和栅栏块之间）；唯一
        //    稳定的位置是整块栅栏的上方。找到块顶，把卡片插到块顶之上、
        //    其上方第一个非卡片窗口之下。
        if let Some(block_top) = find_pecofence_block_top() {
            use windows::Win32::UI::WindowsAndMessaging::{
                GetWindowLongPtrW, GWL_EXSTYLE, WS_EX_TOPMOST,
            };
            let top_hwnd = WHwnd(block_top as *mut core::ffi::c_void);
            let top_ex = unsafe { GetWindowLongPtrW(top_hwnd, GWL_EXSTYLE) } as u32;
            // Peek / 置顶期间不要把卡片抬到普通窗口上面。
            if top_ex & WS_EX_TOPMOST.0 == 0 {
                let order = top_level_order();
                if let Some(top_idx) = order.iter().position(|&h| h == block_top) {
                    let card_set: Vec<isize> = cards.iter().map(|c| c.0 as isize).collect();
                    let all_above = cards.iter().all(|c| {
                        order
                            .iter()
                            .position(|&h| h == c.0 as isize)
                            .is_some_and(|i| i < top_idx)
                    });
                    if !all_above {
                        // 块顶上方第一个不属于卡片的窗口：插到它下面，卡片
                        // 就落在整块栅栏之上、普通窗口之下。
                        let anchor = order[..top_idx]
                            .iter()
                            .rev()
                            .find(|h| !card_set.contains(h))
                            .copied();
                        if let Some(anchor) = anchor {
                            let mut prev = WHwnd(anchor as *mut core::ffi::c_void);
                            for &h in &cards {
                                if !prev.is_invalid() && prev != h {
                                    let _ = SetWindowPos(h, Some(prev), 0, 0, 0, 0, flags);
                                }
                                prev = h;
                            }
                        }
                    }
                }
            }
        }
    }
}

/// 把**指定**卡片压到 HWND_TOPMOST（每卡层级：只作用于 topmost 卡片）。
pub fn place_topmost(cards: &[isize]) {
    use windows::Win32::Foundation::HWND as WHwnd;
    use windows::Win32::UI::WindowsAndMessaging::HWND_TOPMOST;
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
    for &h in cards {
        unsafe {
            let _ = SetWindowPos(
                WHwnd(h as *mut core::ffi::c_void),
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                flags,
            );
        }
    }
}

// ================================================================ 宿主启动

/// 点标题时启动/唤醒宿主程序（路径来自 `--host` 参数，框架不依赖宿主）。
fn launch_host() {
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNOACTIVATE;
    let Some(cfg) = crate::CONFIG.get() else {
        return;
    };
    let Some(host) = cfg.host_exe.as_ref() else {
        return;
    };
    unsafe {
        let verb: Vec<u16> = "open\0".encode_utf16().collect();
        let path: Vec<u16> = format!("{}\0", host.display()).encode_utf16().collect();
        let r = ShellExecuteW(
            hwnd_of_any_card(),
            PCWSTR(verb.as_ptr()),
            PCWSTR(path.as_ptr()),
            None,
            None,
            SW_SHOWNOACTIVATE,
        );
        // 返回值 > 32 = 成功（HINSTANCE 语义）
        if (r.0 as isize) <= 32 {
            // 启动失败：多数是没有窗口关联。忽略（用户可手动启动宿主）。
            eprintln!("platform: launch host failed: {}", host.display());
        }
    }
}

/// 任意一张卡片窗口句柄（ShellExecuteW 的 hwnd 参数，可为 None，这里给卡片让
/// 启动的宿主继承相同显示器的前台上下文）。
fn hwnd_of_any_card() -> Option<HWND> {
    // 顶层窗口查询已有枚举工具；这里直接复用 WndProc 使用的类名列表。
    use windows_sys::Win32::Foundation::HWND as SysHwnd;
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindowThreadProcessId,
    };
    unsafe extern "system" fn collect(hwnd: SysHwnd, lparam: isize) -> i32 {
        let out = unsafe { &mut *(lparam as *mut Option<isize>) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid != 0 && pid == unsafe { GetCurrentProcessId() } {
            let mut buf = [0u16; 32];
            let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
            if n > 0 && String::from_utf16_lossy(&buf[..n as usize]) == WIDGET_CLASS_NAME {
                *out = Some(hwnd as isize);
                return 0;
            }
        }
        1
    }
    let mut found: Option<isize> = None;
    unsafe {
        EnumWindows(Some(collect), &mut found as *mut Option<isize> as isize);
    }
    found.map(|h| HWND(h as *mut core::ffi::c_void))
}

#[cfg(test)]
mod tests {
    use super::{is_pecofence_window_class, rect_covers_monitor};
    use windows::Win32::Foundation::RECT;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn fullscreen_rect_must_cover_whole_monitor() {
        let monitor = rect(0, 0, 3200, 2000);
        assert!(rect_covers_monitor(&rect(0, 0, 3200, 2000), &monitor));
        // 1~2px 的边框误差仍算全屏
        assert!(rect_covers_monitor(&rect(-1, 0, 3201, 2001), &monitor));
        // 普通最大化窗口只覆盖 workArea（任务栏留白）——不算全屏
        assert!(!rect_covers_monitor(&rect(0, 0, 3200, 1960), &monitor));
        // 窗口化
        assert!(!rect_covers_monitor(&rect(100, 100, 1600, 1000), &monitor));
    }

    #[test]
    fn pecofence_window_classes_are_recognized() {
        for class in [
            "PecoFence.Fence",
            "PecoFence.GrabEdge",
            "PecoFence.Shadow",
            "PecoFence.Sentinel",
        ] {
            assert!(is_pecofence_window_class(class), "{class}");
        }
        // Control / MarqueeBand 等辅助窗不在桌面栅栏块里，不能当块顶。
        for class in [
            "PecoFence.Control",
            "PecoFence.MarqueeBand",
            "glassdeck_card",
            "Progman",
            "WorkerW",
            "",
        ] {
            assert!(!is_pecofence_window_class(class), "{class}");
        }
    }
}
