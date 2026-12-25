//! GlassDeck：Windows 11 桌面组件框架。
//!
//! ## 分层架构
//! ```text
//!   app       引擎：进程生命周期、数据监视、卡片调度（不含皮肤内容）
//!     │ 皮肤内容只通过 skins::SKINS 注册表进入引擎
//!     ▼
//!   skins     皮肤层：每块卡片的内容/视图模型，注册进 SKINS
//!     │ 只依赖 canvas 契约 + theme 样式，不知道 Win32 / D2D 的存在
//!     ▼
//!   canvas    绘制契约：Canvas trait —— 皮肤可见的全部绘制 API（跨平台纯 Rust）
//!   theme     样式层：调色板 / 圆角 / 字体 / 卡片外观原语
//!     ▲                  ▲
//!   render             software
//!   （渲染器：按适配器    （CPU 软件光栅，
//!   自动选 GPU/CPU）     集显默认后端）
//!     ▲                  ▲
//!   platform（Win32 平台层：窗口/消息/拖动/桌面 z 序/DPI/单实例/右键菜单）
//!   backdrop（亚克力底图：抓桌面壁纸 → 缩小模糊 → 垫到卡片内容下层）
//!
//!   persist   位置持久化（按皮肤 id 存物理坐标，含 v4 迁移）
//!   layout    数据层：解析宿主数据文件（纯 JSON 契约）→ 快照
//!   timeutil  时间工具（与宿主 VigorHub 同口径）
//!   glyph_atlas 构建期预栅格化字形图集的读取与 blit
//! ```
//!
//! 与宿主程序（如 VigorHub）完全解耦：宿主拉起本进程并传 `--state` 数据
//! 文件路径，框架自己读盘、渲染、拖动、持久化。

#[cfg(windows)]
pub mod app;
#[cfg(windows)]
mod backdrop;
#[cfg(windows)]
pub mod clash;
pub mod context_menu;
pub mod feed;
#[cfg(windows)]
pub mod glyph_atlas;
pub mod lyrics;
#[cfg(windows)]
pub mod platform;
#[cfg(windows)]
pub mod render;

mod canvas;
mod design;
mod layout;
mod persist;
mod precomp;
mod skins;
pub mod software;
mod theme;
pub mod timeutil;

/// 运行配置（命令行解析结果，见 `main.rs`）。
#[derive(Debug, Clone)]
pub struct Config {
    /// 宿主落盘的数据文件（如 VigorHub 的 state.json）。数据监视的对象。
    pub state_path: std::path::PathBuf,
    /// 位置持久化等本框架自己的文件目录。缺省 = state 文件所在目录
    /// （复用宿主的数据目录，widget_pos.json 直接继承旧版存档）。
    pub data_dir: std::path::PathBuf,
    /// 背景合成方式：layered = 纯深色玻璃；acrylic = 壁纸真模糊（毛玻璃）。
    pub backdrop: Backdrop,
    /// 宿主程序 exe 路径（卡片标题点击时启动/唤醒宿主）。可选。
    pub host_exe: Option<std::path::PathBuf>,
    /// 高性能模式：卡片保持显示，数据更新不主动重绘，鼠标点/滚卡片时才用
    /// 最新数据补一帧。默认 true；命令行 `--no-game-mode` / `--no-high-performance`
    /// （旧名 `--no-fullscreen-hide`）关闭。
    pub game_mode: bool,
}

/// 背景合成方式。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Backdrop {
    /// 纯深色玻璃（无背景模糊）。
    Layered,
    /// 亚克力：把卡片背后的桌面壁纸缩小模糊后垫在内容下层（真模糊）。
    Acrylic,
}

impl Backdrop {
    /// 持久化用的键（widget_pos.json 的 `backdrop` 字段）。
    pub fn key(self) -> &'static str {
        match self {
            Backdrop::Layered => "layered",
            Backdrop::Acrylic => "acrylic",
        }
    }

    /// 右键菜单切换。
    pub fn toggled(self) -> Backdrop {
        match self {
            Backdrop::Layered => Backdrop::Acrylic,
            Backdrop::Acrylic => Backdrop::Layered,
        }
    }
}

/// 全局运行配置（main 里设置一次，app/platform/persist 读取）。
pub static CONFIG: std::sync::OnceLock<Config> = std::sync::OnceLock::new();
