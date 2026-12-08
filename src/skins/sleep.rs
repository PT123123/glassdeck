//! 皮肤「昨晚睡眠」：最近一晚时长 + 分期条 + 近 3 晚列表。
//!
//! 内容层——只依赖 [`super::super::canvas::Canvas`] 契约与 [`super::super::theme`]
//! 样式常量，不知道窗口 / Win32 / D2D 的存在。

use super::{draw_text, draw_text_at};
use crate::canvas::Canvas;
use crate::design::{rects::sleep as R, slots::sleep as S};
use crate::layout::SleepNight;
use crate::layout::WidgetSnapshot;
use crate::theme::{self, STAGE_DEEP, STAGE_LIGHT, STAGE_REM};
use crate::timeutil::{epoch_day_to_date, epoch_day_to_iso};

// ================================================================ 几何（只保留与数据相关的比例常量）

const BAR_W: f32 = 300.0;
const ROW_BAR_W: f32 = 96.0;
const ROW_CAP_MIN: i64 = 600;

// ================================================================ 视图模型

/// 近 3 晚里的一行。
#[derive(Clone, Debug, PartialEq)]
pub struct NightRow {
    /// `MM-DD`。
    pub date: String,
    /// 时长条宽度（0..96），按 10 小时封顶、最短 2。
    pub bar_w: f32,
    /// `11h39分`。
    pub hours: String,
    /// `23:10 → 07:00`，无起止记录时为 `—`。
    pub range: String,
}

/// 「昨晚睡眠」卡片的动态内容。
#[derive(Clone, Debug, PartialEq)]
pub struct SleepView {
    /// 大字时长 `11h39分`。
    pub total_label: String,
    /// 醒来那天的 `yyyy-MM-dd`。
    pub date_label: String,
    /// `23:10 → 07:00`。
    pub range_label: String,
    pub deep_label: String,
    pub light_label: String,
    pub rem_label: String,
    /// 分期条各段宽度（x 依次为 18 / 18+deep / 18+deep+light，总宽 300）。
    pub deep_w: f32,
    pub light_w: f32,
    pub rem_w: f32,
    /// 恰 3 条（不足补 `—`）。
    pub rows: [NightRow; 3],
}

/// 分钟数 → `11h39分` / `45分` / `0分`（桥接脚本的 hm()）。
pub fn hm(minutes: i64) -> String {
    let v = minutes.max(0);
    if v >= 60 {
        format!("{}h{:02}分", v / 60, v % 60)
    } else {
        format!("{v}分")
    }
}

/// 入睡/醒来「当天第几分钟」→ `23:10 → 07:00`；没有时刻记录时 `—`。
pub fn night_range(bed_minutes: i64, wake_minutes: i64) -> String {
    if (bed_minutes == 0 && wake_minutes == 0) || bed_minutes == wake_minutes {
        return "—".to_string();
    }
    format!(
        "{} → {}",
        SleepNight::clock(bed_minutes),
        SleepNight::clock(wake_minutes)
    )
}

/// 分期条三段宽度：以 deep+light+rem 为分母（清醒不进条），末段补满避免留缝。
pub fn stage_bar_widths(deep: i64, light: i64, rem: i64) -> (f32, f32, f32) {
    let total = BAR_W as f64;
    let seg = (deep + light + rem).max(1) as f64;
    let dw = (total * deep as f64 / seg).round();
    let lw = (total * light as f64 / seg).round();
    (dw as f32, lw as f32, (total - dw - lw) as f32)
}

/// 近 3 晚行条宽度：10 小时封顶、四舍五入、最短 2。
pub fn night_bar_w(minutes: i64) -> f32 {
    let capped = minutes.clamp(0, ROW_CAP_MIN);
    f32::max(
        2.0,
        (ROW_BAR_W as f64 * capped as f64 / ROW_CAP_MIN as f64).round() as f32,
    )
}

pub fn sleep_view(snap: &WidgetSnapshot) -> SleepView {
    let empty_row = NightRow {
        date: "—".to_string(),
        bar_w: 0.0,
        hours: "—".to_string(),
        range: "—".to_string(),
    };
    let mut rows = [empty_row.clone(), empty_row.clone(), empty_row];
    let mut recent: Vec<&SleepNight> = snap.sleeps.iter().collect();
    // sleeps 已按醒来日去重合并；这里降序取前 3。
    recent.sort_unstable_by(|a, b| b.epoch_day.cmp(&a.epoch_day));

    let Some(last) = recent.first().copied() else {
        return SleepView {
            total_label: "—".to_string(),
            date_label: "—".to_string(),
            range_label: "—".to_string(),
            deep_label: "—".to_string(),
            light_label: "—".to_string(),
            rem_label: "—".to_string(),
            deep_w: 0.0,
            light_w: 0.0,
            rem_w: 0.0,
            rows,
        };
    };

    let total_label = hm(last.total_minutes);
    let date_label = epoch_day_to_iso(last.epoch_day);
    let range_label = night_range(last.bed_minutes, last.wake_minutes);
    let (deep_w, light_w, rem_w) =
        stage_bar_widths(last.deep_minutes, last.light_minutes, last.rem_minutes);
    let deep_label = hm(last.deep_minutes);
    let light_label = hm(last.light_minutes);
    let rem_label = hm(last.rem_minutes);
    for (i, s) in recent.iter().take(3).enumerate() {
        rows[i] = NightRow {
            date: epoch_day_to_date(s.epoch_day),
            bar_w: night_bar_w(s.total_minutes),
            hours: hm(s.total_minutes),
            range: night_range(s.bed_minutes, s.wake_minutes),
        };
    }
    SleepView {
        total_label,
        date_label,
        range_label,
        deep_label,
        light_label,
        rem_label,
        deep_w,
        light_w,
        rem_w,
        rows,
    }
}

// ================================================================ 绘制

pub fn draw(f: &mut dyn Canvas, snap: &WidgetSnapshot, _size: (f32, f32)) {
    let v = sleep_view(snap);
    let l = &crate::precomp::SLEEP[crate::precomp::tier(f.scale())];
    theme::card_chrome(f, l.w, l.h);

    draw_text(f, l.texts[S::TITLE], "昨晚睡眠", theme::TEXT_BRIGHT);
    draw_text(f, l.texts[S::RANGE], &v.range_label, theme::TEXT_BODY);
    draw_text(f, l.texts[S::TOTAL], &v.total_label, STAGE_REM);
    draw_text(f, l.texts[S::DATE], &v.date_label, theme::TEXT_DIM);

    let bar = l.rects[R::STAGE_BAR];
    let r = bar.h / 2.0;
    f.fill_rounded(bar.x, bar.y, v.deep_w, bar.h, r, STAGE_DEEP);
    f.fill_rounded(bar.x + v.deep_w, bar.y, v.light_w, bar.h, r, STAGE_LIGHT);
    f.fill_rounded(
        bar.x + v.deep_w + v.light_w,
        bar.y,
        v.rem_w,
        bar.h,
        r,
        STAGE_REM,
    );
    draw_text(f, l.texts[S::DEEP], &v.deep_label, STAGE_DEEP);
    draw_text(f, l.texts[S::LIGHT], &v.light_label, STAGE_LIGHT);
    draw_text(f, l.texts[S::REM], &v.rem_label, STAGE_REM);
    draw_text(f, l.texts[S::RECENT], "近 3 晚", theme::TEXT_DIM);

    // 近 3 晚 = 编译期行模板 + 行号×pitch
    let list = &l.lists[0];
    for (i, row) in v.rows.iter().enumerate().take(list.capacity as usize) {
        let dy = i as f32 * list.pitch;
        let base = list.first_text as usize;
        draw_text_at(f, l.texts[base], dy, &row.date, theme::TEXT_BODY);
        let mut track = l.rects[list.first_rect as usize];
        track.y += dy;
        f.fill_rounded(
            track.x,
            track.y,
            row.bar_w,
            track.h,
            track.h / 2.0,
            STAGE_DEEP,
        );
        draw_text_at(f, l.texts[base + 1], dy, &row.hours, theme::TEXT_BRIGHT);
        draw_text_at(f, l.texts[base + 2], dy, &row.range, theme::TEXT_BODY);
    }
}

// ================================================================ 测试

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timeutil::ymd_to_epoch_day;

    fn snap(sleeps: Vec<SleepNight>) -> WidgetSnapshot {
        WidgetSnapshot {
            sleeps,
            ..Default::default()
        }
    }

    #[test]
    fn hm_labels() {
        assert_eq!(hm(0), "0分");
        assert_eq!(hm(45), "45分");
        assert_eq!(hm(59), "59分");
        assert_eq!(hm(60), "1h00分");
        assert_eq!(hm(699), "11h39分");
    }

    #[test]
    fn night_range_labels() {
        assert_eq!(night_range(1390, 420), "23:10 → 07:00");
        assert_eq!(night_range(0, 0), "—");
        assert_eq!(night_range(420, 420), "—");
        // 负数/超一天的分钟也要归到一天内
        assert_eq!(night_range(-30, 480), "23:30 → 08:00");
    }

    #[test]
    fn stage_bar_widths_fill_remainder() {
        assert_eq!(stage_bar_widths(90, 180, 30), (90.0, 180.0, 30.0));
        // 末段补满：不因四舍五入留缝
        assert_eq!(stage_bar_widths(100, 100, 101), (100.0, 100.0, 100.0));
        assert_eq!(stage_bar_widths(1, 0, 0), (300.0, 0.0, 0.0));
        // 全零：分母保护为 1，各段都算出 0，rem 作为末段补满（与桥接脚本一致；
        // 完全无数据时的 (0,0,0) 由 sleep_view 的空态单独给出）
        assert_eq!(stage_bar_widths(0, 0, 0), (0.0, 0.0, 300.0));
    }

    #[test]
    fn night_bar_clamps() {
        assert_eq!(night_bar_w(0), 2.0);
        assert_eq!(night_bar_w(300), 48.0);
        assert_eq!(night_bar_w(600), 96.0);
        assert_eq!(night_bar_w(1200), 96.0); // 封顶 10 小时
    }

    #[test]
    fn sleep_view_empty_state() {
        let v = sleep_view(&snap(vec![]));
        assert_eq!(v.total_label, "—");
        assert_eq!(v.range_label, "—");
        assert_eq!((v.deep_w, v.light_w, v.rem_w), (0.0, 0.0, 0.0));
        assert!(v.rows.iter().all(|r| r.date == "—"));
    }

    #[test]
    fn sleep_view_latest_night_and_recent3() {
        let base = ymd_to_epoch_day(2026, 12, 1);
        let mk = |day: i64, total: i64| SleepNight {
            epoch_day: day,
            total_minutes: total,
            bed_minutes: 1390,
            wake_minutes: 420,
            deep_minutes: total / 4,
            light_minutes: total / 2,
            rem_minutes: total - total / 4 - total / 2,
            ..SleepNight::default()
        };
        // 乱序给出，验证取最大醒来日 + 近 3 晚排序
        let s = snap(vec![
            mk(base, 400),
            mk(base + 2, 600),
            mk(base + 1, 500),
            mk(base + 3, 700),
        ]);
        let v = sleep_view(&s);
        assert_eq!(v.date_label, epoch_day_to_iso(base + 3));
        assert_eq!(v.total_label, "11h40分");
        assert_eq!(v.rows[0].date, epoch_day_to_date(base + 3));
        assert_eq!(v.rows[1].date, epoch_day_to_date(base + 2));
        assert_eq!(v.rows[2].date, epoch_day_to_date(base + 1));
        // 分期条：deep/4=175, light/2=350, rem=175 → 300×(175/700, 350/700, 175/700)
        assert_eq!((v.deep_w, v.light_w, v.rem_w), (75.0, 150.0, 75.0));
    }
}
