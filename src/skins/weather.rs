//! 皮肤「天气」：大字号、低信息密度版（320×330）。
//!
//! 大图标 + 蓝色大温度 + 天气短语 + 三日预报（日期/图标/短语/高低温/概率）+
//! 湿度/雨量/风向/UV 四格信息。原「未来 2 小时降水」柱状图与日出日落两行
//! 已移除：那部分字号只有 8–9px、内容又密，在 27 寸 100% 屏上读不清。
//! 数据来自 [`crate::feed`]（Open-Meteo，卡片自抓）。
//!
//! 布局坐标在 `design::weather()` 设计稿里，构建期求解成静态表；正文最小
//! 13px（高于桌面文件名），WMO 短语/图标映射抄自 WeatherDetailed.ini。

use super::{draw_text, draw_text_at};
use crate::canvas::Canvas;
use crate::design::{rects::weather as R, slots::weather as S};
use crate::feed::wind_dir_label;
use crate::theme;

/// WMO code → 中文短语（ini: MeasurePhrase Substitute）。
pub fn wmo_phrase(code: i64) -> &'static str {
    match code {
        0 => "晴",
        1 => "晴间多云",
        2 => "多云",
        3 => "阴",
        45 => "雾",
        48 => "冻雾",
        51 => "小毛毛雨",
        53 => "毛毛雨",
        55 => "大毛毛雨",
        56 => "冻毛毛雨",
        57 => "强冻毛毛雨",
        61 => "小雨",
        63 => "中雨",
        65 => "大雨",
        66 => "冻雨",
        67 => "强冻雨",
        71 => "小雪",
        73 => "中雪",
        75 => "大雪",
        77 => "雪粒",
        80 => "阵雨",
        81 => "强阵雨",
        82 => "暴雨",
        85 => "阵雪",
        86 => "强阵雪",
        95 => "雷阵雨",
        96 => "雷阵雨伴冰雹",
        99 => "强雷暴伴冰雹",
        _ => "未知",
    }
}

/// WMO code → 图标字形（ini: MeasureIcon Substitute，Segoe UI Symbol）。
pub fn wmo_icon(code: i64) -> char {
    match code {
        0 | 1 => '☀',
        2 => '⛅',
        3 => '☁',
        45 | 48 => '≋',
        51..=67 | 80..=82 => '☂',
        71..=77 | 85 | 86 => '❄',
        95..=99 => '⚡',
        _ => '…',
    }
}

/// 降水概率 → 「NN%」（Lua popText：四舍五入）。
pub fn pop_text(p: Option<f64>) -> String {
    match p {
        None => "--".into(),
        Some(p) => format!("{}%", (p + 0.5).floor() as i64),
    }
}

/// 温度 → 「NN.N°」（ini: Lua fmt(v,1)，带一位小数）。
fn temp_label(c: Option<f64>) -> String {
    match c {
        None => "--°".into(),
        Some(c) => format!("{c:.1}°"),
    }
}

pub fn draw(f: &mut dyn Canvas, _snap: &crate::layout::WidgetSnapshot, _size: (f32, f32)) {
    let l = &crate::precomp::WEATHER[crate::precomp::tier(f.scale())];
    // 深色玻璃底（ini: CardFill=12,18,28,0 是给 FrostedGlass 亚克力留的透明；
    // layered 模式没有系统模糊，theme::WX_CARD_BG 提了 alpha 保证可读）
    f.fill_rounded(0.0, 0.0, l.w, l.h, theme::CARD_RADIUS, theme::WX_CARD_BG);
    f.stroke_rounded(
        0.5,
        0.5,
        l.w - 1.0,
        l.h - 1.0,
        theme::CARD_RADIUS,
        theme::WX_CARD_BORDER,
        1.0,
    );

    let Some(wx) = crate::feed::weather() else {
        draw_text(f, l.texts[S::ICON], "…", theme::RAIN_PINK);
        draw_text(f, l.texts[S::PHRASE], "等待数据…", theme::RAIN_DIM);
        return;
    };

    // ---- 顶部：图标 / 温度 / 体感 / 短语 ----
    draw_text(
        f,
        l.texts[S::ICON],
        &wmo_icon(wx.code).to_string(),
        theme::RAIN_PINK,
    );
    // ini: Text=#ValTemp##TempUnit#，TempUnit=°C（fmt 已带一位小数）
    let temp = format!("{}C", temp_label(wx.temp));
    draw_text(f, l.texts[S::TEMP], &temp, theme::RAIN_BLUE);
    let feels = format!("体感 {}", temp_label(wx.feels));
    draw_text(f, l.texts[S::FEELS], &feels, theme::RAIN_DIM);
    let phrase = wmo_phrase(wx.code);
    draw_text(f, l.texts[S::PHRASE], phrase, theme::RAIN_RED);
    line(f, l.rects[R::SEP1]);

    // ---- 三日预报：日期 / 图标 / 短语 / 高低温 / 概率（无表头，减少堆字）----
    let fc = &l.lists[0];
    for (i, d) in wx.days.iter().enumerate().take(fc.capacity as usize) {
        let dy = i as f32 * fc.pitch;
        let base = fc.first_text as usize;
        draw_text_at(f, l.texts[base], dy, &d.date, theme::RAIN_WHITE);
        draw_text_at(
            f,
            l.texts[base + 1],
            dy,
            &wmo_icon(d.code).to_string(),
            theme::RAIN_PINK,
        );
        draw_text_at(
            f,
            l.texts[base + 2],
            dy,
            wmo_phrase(d.code),
            theme::RAIN_WHITE,
        );
        let tl = format!("{}/{}", temp_label(d.hi), temp_label(d.lo));
        draw_text_at(f, l.texts[base + 3], dy, &tl, theme::RAIN_WHITE);
        draw_text_at(f, l.texts[base + 4], dy, &pop_text(d.pop), theme::RAIN_BLUE);
        // 量条：轨道（白 30） + 填充（蓝 220，宽 = 槽宽×概率，最小 2）
        let mut track = l.rects[fc.first_rect as usize];
        track.y += dy;
        // 有概率 → 只画蓝色量条；无概率/0% → 画整条淡色轨道。
        match d.pop {
            Some(p) if p > 0.0 => {
                let w = (track.w * (p / 100.0) as f32).clamp(2.0, track.w);
                f.fill_rounded(
                    track.x,
                    track.y,
                    w,
                    track.h,
                    track.h / 2.0,
                    with_alpha(theme::RAIN_BLUE, 220),
                );
            }
            _ => {
                f.fill_rounded(
                    track.x,
                    track.y,
                    track.w,
                    track.h,
                    track.h / 2.0,
                    [255, 255, 255, 30],
                );
            }
        }
    }
    line(f, l.rects[R::SEP2]);

    // ---- 信息格：湿度 / 雨量 | 风向 / UV ----
    let hum = format!("{}%", fmt_int(wx.humidity));
    let rain = format!("{} mm", fmt_1(wx.rain_sum));
    let wind = format!(
        "{} {} km/h",
        wx.wind_dir.map(wind_dir_label).unwrap_or("--"),
        fmt_1(wx.wind),
    );
    let uv = fmt_1(wx.uv);
    let cells = [
        (S::INFO0, "湿度", hum.as_str()),
        (S::INFO0 + 2, "风向", wind.as_str()),
        (S::INFO0 + 4, "雨量", rain.as_str()),
        (S::INFO0 + 6, "UV", uv.as_str()),
    ];
    for (base, label, value) in cells {
        draw_text(f, l.texts[base], label, theme::RAIN_DIM);
        draw_text(f, l.texts[base + 1], value, theme::RAIN_WHITE);
    }

    // ---- 页脚：位置 · 更新时间 ----
    let foot = format!("{} · {} 更新", wx.area, hhmm(wx.fetched_ms));
    draw_text(f, l.texts[S::FOOTER], &foot, theme::RAIN_DIM);
}

/// 水平分隔线（矩形由编译期布局给出）。
fn line(f: &mut dyn Canvas, r: crate::design::Rect) {
    f.stroke_polyline(&[(r.x, r.y), (r.x + r.w, r.y)], theme::RAIN_SEP, 1.0);
}

fn with_alpha(c: [u8; 4], a: u8) -> [u8; 4] {
    [c[0], c[1], c[2], a]
}

/// UTC 毫秒 → 本地 HH:MM（东八区）。
fn hhmm(ms: i64) -> String {
    use crate::timeutil::LOCAL_UTC_OFFSET_SECS;
    let secs = ms.div_euclid(1000) + LOCAL_UTC_OFFSET_SECS;
    let tod = secs.rem_euclid(86_400);
    format!("{:02}:{:02}", tod / 3600, tod % 3600 / 60)
}

/// 整数格式（None → `--`）。
fn fmt_int(v: Option<f64>) -> String {
    match v {
        None => "--".into(),
        Some(v) => format!("{}", v.round() as i64),
    }
}

/// 1 位小数（None → `--`）。
fn fmt_1(v: Option<f64>) -> String {
    match v {
        None => "--".into(),
        Some(v) => format!("{v:.1}"),
    }
}

// ================================================================ 测试

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wmo_mapping_matches_ini() {
        assert_eq!(wmo_phrase(0), "晴");
        assert_eq!(wmo_phrase(1), "晴间多云");
        assert_eq!(wmo_phrase(2), "多云");
        assert_eq!(wmo_phrase(3), "阴");
        assert_eq!(wmo_phrase(65), "大雨");
        assert_eq!(wmo_phrase(95), "雷阵雨");
        assert_eq!(wmo_phrase(42), "未知");
        assert_eq!(wmo_icon(0), '☀');
        assert_eq!(wmo_icon(2), '⛅');
        assert_eq!(wmo_icon(3), '☁');
        assert_eq!(wmo_icon(45), '≋');
        assert_eq!(wmo_icon(61), '☂');
        assert_eq!(wmo_icon(71), '❄');
        assert_eq!(wmo_icon(95), '⚡');
    }

    #[test]
    fn pop_rounding() {
        assert_eq!(pop_text(None), "--");
        assert_eq!(pop_text(Some(9.6)), "10%");
        assert_eq!(pop_text(Some(0.0)), "0%");
        assert_eq!(pop_text(Some(79.4)), "79%");
    }

    #[test]
    fn temp_formatting_has_one_decimal() {
        // ini: Lua fmt(v,1) → 保留一位小数
        assert_eq!(temp_label(Some(21.4)), "21.4°");
        assert_eq!(temp_label(Some(-3.6)), "-3.6°");
        assert_eq!(temp_label(None), "--°");
    }
}
