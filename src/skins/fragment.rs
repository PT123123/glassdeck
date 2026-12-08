//! 皮肤「今日碎片」：8 周 × 7 天活跃热力点阵（对齐手机端同名卡片）。
//!
//! 内容层——只依赖 [`super::super::canvas::Canvas`] 契约与 [`super::super::theme`]
//! 样式常量，不知道窗口 / Win32 / D2D 的存在。

use super::{draw_text, local_hhmm};
use crate::canvas::Canvas;
use crate::design::slots::fragment as S;
use crate::layout::WidgetSnapshot;
use crate::theme::{self, HEAT_COLORS};

// ================================================================ 视图模型

/// 「今日碎片」卡片的动态内容。
#[derive(Clone, Debug, PartialEq)]
pub struct FragmentView {
    /// 右上角「数据截至」时刻，本地 HH:MM。
    pub updated: String,
    /// 「48 天」：有使用数据的天数。
    pub days_label: String,
    /// 底部一行「03:58起 15:37睡」，来自最近一段屏幕熄屏区间。
    pub sleep_line: String,
    /// 恰 56 项：idx = col*7 + row（列=周 从旧到新，行=周一到周日）。
    pub cells: [[u8; 4]; 56],
}

/// 活跃秒数 → 热力级别（相对峰值 6 级，阈值同桥接脚本）。
pub fn heat_level(sec: i64, peak: i64) -> usize {
    if sec <= 0 || peak <= 0 {
        return 0;
    }
    let r = sec as f64 / peak as f64;
    if r < 0.12 {
        1
    } else if r < 0.3 {
        2
    } else if r < 0.55 {
        3
    } else if r < 0.8 {
        4
    } else {
        5
    }
}

/// 8 周 × 7 天的格子颜色。`day = today - (7-col)*7 + row - weekday`：
/// 最后一列是本周（右下角 = 今天），行 0 = 周一。
pub fn fragment_cells(usage_days: &[(i64, i64)], today: i64, weekday: i64) -> [[u8; 4]; 56] {
    let by_day: std::collections::HashMap<i64, i64> = usage_days.iter().copied().collect();
    let peak = by_day.values().copied().max().unwrap_or(0);
    let mut cells = [[0u8; 4]; 56];
    for col in 0..8usize {
        for row in 0..7usize {
            let idx = col * 7 + row;
            let day = today - (7 - col as i64) * 7 + row as i64 - weekday;
            let sec = by_day.get(&day).copied().unwrap_or(0);
            cells[idx] = HEAT_COLORS[heat_level(sec, peak)];
        }
    }
    cells
}

pub fn fragment_view(snap: &WidgetSnapshot) -> FragmentView {
    let cells = fragment_cells(&snap.usage_days, snap.today(), snap.weekday());
    let updated = local_hhmm(snap.now_millis);
    let days_label = format!("{} 天", snap.usage_days.len());
    let sleep_line = match snap.screen_last {
        Some((start, end)) => format!("{}起 {}睡", local_hhmm(start), local_hhmm(end)),
        None => "—".to_string(),
    };
    FragmentView {
        updated,
        days_label,
        sleep_line,
        cells,
    }
}

// ================================================================ 绘制

pub fn draw(f: &mut dyn Canvas, snap: &WidgetSnapshot, _size: (f32, f32)) {
    let v = fragment_view(snap);
    // 编译期静态表：按显示器缩放选档位，之后只查表。
    let l = &crate::precomp::FRAGMENT[crate::precomp::tier(f.scale())];
    theme::card_chrome(f, l.w, l.h);
    draw_text(f, l.texts[S::TITLE], "今日碎片", theme::TEXT_BRIGHT);
    draw_text(f, l.texts[S::UPDATED], &v.updated, theme::TEXT_DIM);
    draw_text(f, l.texts[S::DAYS], &v.days_label, theme::TEXT_BODY);
    let cell = l.cell_size;
    for (i, rgba) in v.cells.iter().enumerate() {
        let (x, y) = l.points[i];
        f.fill_rounded(x, y, cell, cell, 3.0, *rgba);
    }
    draw_text(f, l.texts[S::FOOT], &v.sleep_line, theme::STAGE_REM);
}

// ================================================================ 测试

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timeutil::ymd_to_epoch_day;

    #[test]
    fn heat_level_thresholds() {
        // sec<=0 恒为 0 级；其余按 r = sec/peak 的 <0.12/<0.3/<0.55/<0.8 分档
        assert_eq!(heat_level(0, 1000), 0);
        assert_eq!(heat_level(-5, 1000), 0);
        assert_eq!(heat_level(119, 1000), 1);
        assert_eq!(heat_level(120, 1000), 2);
        assert_eq!(heat_level(300, 1000), 3);
        assert_eq!(heat_level(550, 1000), 4);
        assert_eq!(heat_level(800, 1000), 5);
        assert_eq!(heat_level(1000, 1000), 5);
        assert_eq!(heat_level(50, 0), 0); // 峰值为 0（无数据）防御
    }

    #[test]
    fn fragment_grid_maps_week_columns() {
        // 2026-12-06 是周日（weekday=6）
        let today = ymd_to_epoch_day(2026, 12, 6);
        let weekday = (today + 3).rem_euclid(7);
        assert_eq!(weekday, 6);
        let usage = vec![(today, 1000), (today - 1, 500)];
        let cells = fragment_cells(&usage, today, weekday);
        // 右下角 (col=7,row=6) = 今天；其上方一行（row=5）= 昨天
        assert_eq!(cells[7 * 7 + 6], HEAT_COLORS[5]); // 今天 = 峰值
        assert_eq!(cells[7 * 7 + 5], HEAT_COLORS[heat_level(500, 1000)]); // 昨天 0.5 → 4 级
                                                                          // 最左列（col=0）全是 8 周前，无数据 → 0 级
        assert_eq!(cells[0], HEAT_COLORS[0]);
    }

    #[test]
    fn compiled_cells_are_compact_and_inside_card() {
        let l = &crate::precomp::FRAGMENT[0];
        assert_eq!(l.points.len(), 56);
        assert!(l.cell_size <= 15.5, "cell too big: {}", l.cell_size);
        for &(x, y) in l.points {
            assert!(x >= 0.0 && y >= 0.0);
            assert!(x + l.cell_size <= l.w + 0.01 && y + l.cell_size <= l.h + 0.01);
        }
    }

    #[test]
    fn fragment_view_labels() {
        let mut s = WidgetSnapshot {
            usage_days: vec![(100, 3600), (101, 1200)],
            ..Default::default()
        };
        s.screen_last = Some((
            86_400_000 * 20600 + 19 * 3_600_000,
            86_400_000 * 20600 + 23 * 3_600_000,
        ));
        s.now_millis = 86_400_000 * 20601 + 12 * 3_600_000; // 本地 20:00
        let v = fragment_view(&s);
        assert_eq!(v.days_label, "2 天");
        assert_eq!(v.updated, "20:00");
        assert_eq!(v.sleep_line, "03:00起 07:00睡");
        // 56 格都有颜色且首尾是合法热力色
        assert_eq!(v.cells.len(), 56);
        assert!(HEAT_COLORS.contains(&v.cells[0]));
    }
}
