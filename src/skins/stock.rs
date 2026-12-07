//! 皮肤「行情」：关注列表的名称 / 现价 / 涨跌幅（涨红跌绿）。
//!
//! 数据来自宿主 VigorHub（腾讯行情，交易时段 3 分钟一拉）；没有数据时渲染空态。

use crate::canvas::Canvas;
use crate::layout::WidgetSnapshot;
use crate::theme;
use super::{local_hhmm, right_x};

/// 行 y 起点 / 行距。
const ROW0: f32 = 38.0;
const ROW_STEP: f32 = 32.0;
/// 现价右对齐边缘（给涨跌幅留出右侧一段）。
const PRICE_RIGHT: f32 = 152.0;
/// 涨跌幅右对齐边缘。
const PCT_RIGHT: f32 = 206.0;

/// 涨跌幅 → 「+0.46%」样式（带符号）。
pub fn pct_label(p: f64) -> String {
    if p.is_nan() {
        return "—".to_string();
    }
    format!("{p:+.2}%")
}

/// 涨跌幅颜色：涨红 / 跌绿 / 平与无效用正文色（中国习惯）。
pub fn pct_color(p: f64) -> [u8; 4] {
    if p > 0.0 {
        theme::UP_RED
    } else if p < 0.0 {
        theme::DOWN_GREEN
    } else {
        theme::TEXT_BODY
    }
}

pub fn draw(f: &mut dyn Canvas, snap: &WidgetSnapshot, size: (f32, f32)) {
    let (w, h) = size;
    theme::card_chrome(f, w, h);
    f.text(14.0, 7.0, "行情", 11.0, true, theme::TEXT_BRIGHT);

    if snap.stocks.is_empty() {
        f.text(
            right_x("等待数据…", 9.0, w - 14.0),
            66.0,
            "等待数据…",
            9.0,
            false,
            theme::TEXT_DIM,
        );
        return;
    }

    // 右上角「数据截至」：快照抓取时刻（宿主落盘即重绘，足够近似拉取时刻）
    let updated_label = local_hhmm(snap.now_millis);
    f.text(
        right_x(&updated_label, 8.0, w - 14.0),
        9.0,
        &updated_label,
        8.0,
        false,
        theme::TEXT_DIM,
    );

    for (i, s) in snap.stocks.iter().enumerate() {
        let y = ROW0 + i as f32 * ROW_STEP;
        f.text(14.0, y, &s.name, 11.0, false, theme::TEXT_BODY);
        f.text(
            right_x(&format!("{:.2}", s.price), 10.0, PRICE_RIGHT),
            y + 1.0,
            &format!("{:.2}", s.price),
            10.0,
            false,
            theme::TEXT_BRIGHT,
        );
        let pct = pct_label(s.change_pct);
        f.text(
            right_x(&pct, 10.0, PCT_RIGHT),
            y + 1.0,
            &pct,
            10.0,
            false,
            pct_color(s.change_pct),
        );
    }
}

// ================================================================ 测试

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pct_label_sign_and_flat() {
        assert_eq!(pct_label(0.456), "+0.46%");
        assert_eq!(pct_label(-1.2), "-1.20%");
        assert_eq!(pct_label(0.0), "+0.00%");
        assert_eq!(pct_label(f64::NAN), "—");
    }

    #[test]
    fn pct_color_china_convention() {
        // 涨红跌绿
        assert_eq!(pct_color(1.0), theme::UP_RED);
        assert_eq!(pct_color(-0.5), theme::DOWN_GREEN);
        assert_eq!(pct_color(0.0), theme::TEXT_BODY);
    }
}
