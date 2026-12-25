//! 皮肤层：注册表 + 各卡片的视图模型与绘制。
//!
//! **新增一块桌面组件**（股票 / 天气 / 任意卡片）：
//! 1. 新建 `skins/xxx.rs`：写视图模型 + `draw_xxx(f: &mut dyn Canvas, snap, size)`
//!    （坐标一律 96dpi 逻辑像素，引擎按显示器 DPI 自动换算）；颜色引用
//!    [`super::theme`] 的语义常量，不要内联 magic color；
//! 2. 在 [`SKINS`] 注册一项 [`SkinSpec`]：`id` 唯一（位置持久化的键，上线后
//!    不要再改）、`size`、`default_pos`、`title_click_w`（点这一小段标题唤醒
//!    主窗口）；
//! 3. 结束。引擎会自动建窗、处理拖动/持久化（`widget_pos.json` v5 按 id 存），
//!    不需要改引擎代码。若需要新数据，先在 [`super::layout::WidgetSnapshot`]
//!    里加数据源。
//!
//! 子模块清单：[`fragment`]（今日碎片）、[`sleep`]（昨晚睡眠）、
//! [`stock`]（行情）、[`weather`]（天气）、[`lyrics`]（桌面歌词）。

mod clash;
mod fragment;
mod lyrics;
mod sleep;
mod stock;
mod weather;

use crate::canvas::Canvas;
use crate::layout::WidgetSnapshot;
use crate::timeutil::LOCAL_UTC_OFFSET_SECS;

// ================================================================ 皮肤注册表

/// 一块桌面卡片的静态定义（引擎据此建窗/拖动/持久化/调度绘制）。
pub struct SkinSpec {
    /// 稳定 id：位置持久化的键，**改了等于丢存档**，上线后不要再改。
    pub id: &'static str,
    /// 卡片标题（用于日志/调试；窗口类名统一由引擎管理）。
    pub title: &'static str,
    /// 96dpi 逻辑尺寸；引擎按所在显示器真实 DPI 换算物理像素。
    pub size: (f32, f32),
    /// 首次运行/存档失效时的默认位置（物理屏幕坐标，主屏 100% 缩放下与逻辑一致）。
    pub default_pos: (i32, i32),
    /// 标题可点击区域宽度（逻辑像素）：点击唤醒 VigorHub 主窗口。
    pub title_click_w: f32,
    /// 绘制函数：坐标一律 96dpi 逻辑像素。只依赖 [`Canvas`] 契约。
    pub draw: fn(&mut dyn Canvas, &WidgetSnapshot, (f32, f32)),
}

/// 全部桌面皮肤。顺序即窗口创建顺序（也是 `GWLP_USERDATA` 的索引）。
pub static SKINS: &[SkinSpec] = &[
    SkinSpec {
        id: "fragment",
        title: "今日碎片",
        size: (155.0, 212.0),
        default_pos: (1203, 383),
        title_click_w: 75.0,
        draw: fragment::draw,
    },
    SkinSpec {
        id: "sleep",
        title: "昨晚睡眠",
        size: (360.0, 280.0),
        default_pos: (1880, 70),
        title_click_w: 90.0,
        draw: sleep::draw,
    },
    SkinSpec {
        id: "weather",
        title: "天气",
        // 精简掉 2 小时降水表后重新排版；正文最小 13px，按 CARD_PAD 留足空间。
        size: (320.0, 340.0),
        default_pos: (1460, 70),
        title_click_w: 40.0,
        draw: weather::draw,
    },
    SkinSpec {
        id: "stock",
        title: "行情",
        // Stock ini 同款宽度；高度 174 = 165 + 上下 CARD_PAD 余量
        size: (250.0, 174.0),
        default_pos: (1460, 470),
        title_click_w: 40.0,
        draw: stock::draw,
    },
    SkinSpec {
        id: "lyrics",
        title: "桌面歌词",
        // MusicLyrics.ini 同款尺寸（WinW=560 / WinH=150）
        size: (560.0, 150.0),
        default_pos: (1203, 610),
        title_click_w: 120.0,
        draw: lyrics::draw,
    },
    SkinSpec {
        id: "clash",
        title: "Clash 流量",
        // 与行情卡同宽；高度 174 = 165 + 上下 CARD_PAD 余量
        size: (250.0, 174.0),
        default_pos: (1046, 450),
        title_click_w: 70.0,
        draw: clash::draw,
    },
];

/// 顶部标题区高度（逻辑像素）：各卡片的标题都在这一条里；整卡可拖。
pub const DRAG_H: f32 = 30.0;

// ================================================================ 皮肤共用工具

/// UTC 毫秒 → 本地 `HH:MM`（东八区约定与 model.rs 一致）。
pub fn local_hhmm(ms: i64) -> String {
    let secs = ms.div_euclid(1000) + LOCAL_UTC_OFFSET_SECS;
    let tod = secs.rem_euclid(86_400);
    format!("{:02}:{:02}", tod / 3600, tod % 3600 / 60)
}

/// 按编译期槽位画一行文字。
///
/// 槽位宽度是构建期用真实字形量出的最坏情况宽度，并已断言不与邻居重叠；
/// 运行时只有右对齐/居中的**动态**文字需要在槽内平移（宽度来自图集
/// advance，不再是估算）。
pub fn draw_text(f: &mut dyn Canvas, b: crate::design::TextBox, s: &str, rgba: [u8; 4]) {
    if s.is_empty() {
        return;
    }
    let s = if b.max_chars > 0 {
        clamp_chars(s, b.max_chars as usize)
    } else {
        s
    };
    use crate::design::Align;
    let width = match b.align {
        Align::Left => 0.0,
        Align::Center | Align::Right => f.text_width(s, b.size, b.bold),
    };
    let x = match b.align {
        Align::Left => b.x,
        Align::Center => b.x + (b.w - width) * 0.5,
        Align::Right => b.x + b.w - width,
    };
    f.text(x, b.y, s, b.size, b.bold, rgba);
}

/// 动态列表第 i 行：只做一次加法（槽位 y + i×pitch），不重新布局。
pub fn draw_text_at(
    f: &mut dyn Canvas,
    mut b: crate::design::TextBox,
    dy: f32,
    s: &str,
    rgba: [u8; 4],
) {
    b.y += dy;
    draw_text(f, b, s, rgba);
}

/// 按字符数安全截断（构建期已按「最宽字符 = 1em」算出列能容纳的上限）。
fn clamp_chars(s: &str, max: usize) -> &str {
    match s.char_indices().nth(max) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

// ================================================================ 测试

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skin_registry_is_sane() {
        // id 唯一且非空、尺寸为正——新增皮肤时最先被这条挡住低级错误。
        let mut ids = std::collections::HashSet::new();
        for s in SKINS {
            assert!(!s.id.is_empty());
            assert!(ids.insert(s.id), "duplicate skin id: {}", s.id);
            assert!(s.size.0 > 0.0 && s.size.1 > 0.0);
            assert!(s.title_click_w > 0.0 && s.title_click_w <= s.size.0);
        }
    }

    #[test]
    fn local_hhmm_uses_utc8() {
        use crate::timeutil::ymd_to_epoch_day;
        // 2026-12-06 12:45:00 UTC → 本地 20:45
        let base = ymd_to_epoch_day(2026, 12, 6) * 86_400 + 12 * 3600 + 45 * 60;
        assert_eq!(local_hhmm(base * 1000), "20:45");
        // 跨 0 点：16:05 UTC → 次日 00:05
        let late = base + 3 * 3600 + 20 * 60;
        assert_eq!(local_hhmm(late * 1000), "00:05");
    }

    #[test]
    fn clamp_chars_is_char_safe() {
        assert_eq!(clamp_chars("今日碎片", 2), "今日");
        assert_eq!(clamp_chars("abc", 9), "abc");
        assert_eq!(clamp_chars("", 3), "");
    }

    #[test]
    fn skin_sizes_match_compiled_layout() {
        // 注册表尺寸必须与设计稿一致：窗口按 spec.size 建，布局表按同一尺寸算。
        for (i, spec) in SKINS.iter().enumerate() {
            let (id, w, h) = crate::design::CARD_SIZES[i];
            assert_eq!(spec.id, id);
            assert_eq!(spec.size, (w, h), "{} size drifted", spec.id);
        }
    }
}
