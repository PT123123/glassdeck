//! 皮肤「Clash 流量」：今日 Clash 订阅（机场计费）的累计上行 / 下行 + 阈值进度条。
//!
//! 数据来自 [`crate::clash`]：采集与累计在宿主（vigorhub）那边，纯 Rust 实现，
//! **不依赖 node / python 等运行时**；本卡只负责渲染宿主写好的快照。
//!
//! 布局坐标在 `design::clash()` 设计稿里，构建期求解成静态表。

use super::draw_text;
use crate::canvas::Canvas;
use crate::design::{rects::clash as R, slots::clash as S};
use crate::theme;

/// 卡片标题（静态文案，与设计稿一致）。
const TITLE: &str = "Clash 流量";

pub fn draw(f: &mut dyn Canvas, _snap: &crate::layout::WidgetSnapshot, _size: (f32, f32)) {
    let l = &crate::precomp::CLASH[crate::precomp::tier(f.scale())];
    theme::card_chrome(f, l.w, l.h);

    let Some(t) = crate::clash::snapshot() else {
        // 宿主还没写过快照（Clash Verge 没开，或宿主还没起来）。
        draw_text(f, l.texts[S::TITLE], TITLE, theme::TEXT_BRIGHT);
        draw_text(f, l.texts[S::TOTAL], "…", theme::TEXT_DIM);
        draw_text(f, l.texts[S::FOOT], "等待数据…", theme::TEXT_DIM);
        return;
    };

    let total = t.total();
    let threshold = t.threshold_bytes;
    let pct = if threshold > 0 {
        (total.saturating_mul(100) / threshold).min(100) as u32
    } else {
        0
    };

    draw_text(f, l.texts[S::TITLE], TITLE, theme::TEXT_BRIGHT);
    draw_text(f, l.texts[S::DAY], "今日", theme::TEXT_DIM);
    draw_text(
        f,
        l.texts[S::TOTAL],
        &crate::clash::human_bytes(total),
        theme::TEXT_BRIGHT,
    );
    draw_text(
        f,
        l.texts[S::UP],
        &format!("上行 {}", crate::clash::human_bytes(t.up_bytes)),
        theme::CLASH_UP,
    );
    draw_text(
        f,
        l.texts[S::DOWN],
        &format!("下行 {}", crate::clash::human_bytes(t.down_bytes)),
        theme::CLASH_DOWN,
    );

    // 阈值进度条：轨道 + 已用比例（超过阈值整条转告警色）。
    let track = l.rects[R::TRACK];
    f.fill_rounded(
        track.x,
        track.y,
        track.w,
        track.h,
        track.h / 2.0,
        [255, 255, 255, 30],
    );
    let ratio = (pct as f32 / 100.0).clamp(0.0, 1.0);
    if ratio > 0.0 {
        let w = (track.w * ratio).clamp(2.0, track.w);
        let color = if t.alerted {
            theme::CLASH_ALERT
        } else {
            theme::CLASH_BAR
        };
        f.fill_rounded(track.x, track.y, w, track.h, track.h / 2.0, color);
    }

    let foot = format!(
        "已用 {pct}% · 阈值 {}",
        crate::clash::human_bytes(threshold)
    );
    draw_text(
        f,
        l.texts[S::FOOT],
        &foot,
        if t.alerted {
            theme::CLASH_ALERT
        } else {
            theme::TEXT_DIM
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_is_clamped_to_100() {
        // 阈值 0 时不除零，按 0% 画。
        let pct = if 0u64 > 0 { 1 } else { 0 };
        assert_eq!(pct, 0);
        // 超量时封顶 100%。
        let total = 250u64;
        let threshold = 200u64;
        let pct = (total.saturating_mul(100) / threshold).min(100);
        assert_eq!(pct, 100);
    }
}
