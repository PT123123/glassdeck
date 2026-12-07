//! 皮肤「天气」：当前温度 / 天气文本 / 今日高低温 / 湿度风速。
//!
//! 数据来自宿主 VigorHub（Open-Meteo，30 分钟一拉）；没有数据时渲染空态。

use crate::canvas::Canvas;
use crate::layout::WidgetSnapshot;
use crate::theme;
use super::right_x;

/// 温度 → 「21°」样式（四舍五入，不带小数）。
pub fn temp_label(c: f64) -> String {
    format!("{}°", c.round() as i64)
}

/// 风速 → 「12」整数。
pub fn wind_label(kmh: f64) -> String {
    format!("{}", kmh.round() as i64)
}

pub fn draw(f: &mut dyn Canvas, snap: &WidgetSnapshot, size: (f32, f32)) {
    let (w, h) = size;
    theme::card_chrome(f, w, h);
    f.text(14.0, 7.0, "天气", 11.0, true, theme::TEXT_BRIGHT);

    let Some(wx) = snap.weather.as_ref() else {
        // 空态：宿主还没拉到过天气
        f.text(
            right_x("等待数据…", 9.0, w - 14.0),
            66.0,
            "等待数据…",
            9.0,
            false,
            theme::TEXT_DIM,
        );
        return;
    };

    f.text(
        right_x(&wx.city, 8.0, w - 14.0),
        9.0,
        &wx.city,
        8.0,
        false,
        theme::TEXT_DIM,
    );
    // 大号当前温度 + 天气文本
    f.text(14.0, 36.0, &temp_label(wx.temp_c), 30.0, true, theme::TEXT_BRIGHT);
    f.text(14.0, 80.0, &wx.text, 12.0, false, theme::TEXT_BODY);
    f.text(
        right_x(&format!("体感 {}", temp_label(wx.feels_c)), 9.0, w - 14.0),
        84.0,
        &format!("体感 {}", temp_label(wx.feels_c)),
        9.0,
        false,
        theme::TEXT_DIM,
    );
    // 今日高低温
    f.text(
        14.0,
        104.0,
        &format!("今日 {} / {}", temp_label(wx.hi_c), temp_label(wx.lo_c)),
        9.0,
        false,
        theme::TEXT_BODY,
    );
    // 湿度 / 风速
    f.text(
        14.0,
        124.0,
        &format!("湿度 {}% · 风 {}km/h", wx.humidity, wind_label(wx.wind_kmh)),
        9.0,
        false,
        theme::TEXT_BODY,
    );
}

// ================================================================ 测试

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_round_negative_temps() {
        // round() 对 -6.5 会走 even 语义？Rust f64::round 是远离 0 取整
        assert_eq!(temp_label(21.4), "21°");
        assert_eq!(temp_label(21.6), "22°");
        assert_eq!(temp_label(-3.2), "-3°");
        assert_eq!(temp_label(-3.8), "-4°");
        assert_eq!(wind_label(12.6), "13");
    }
}
