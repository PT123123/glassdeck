//! 皮肤「天气」：Rainmeter WeatherDetailed（320×372）同款布局。
//!
//! 大图标 + 蓝色大温度 + 天气短语 + 三日预报表（概率量条）+
//! 湿度/雨量/风向/日出/日落/UV 信息格 + 未来 2 小时降水柱状图。
//! 数据来自 [`crate::feed`]（Open-Meteo，卡片自抓）。
//!
//! 布局坐标在 `design::weather()` 设计稿里（对齐原 `WeatherDetailed.ini`），
//! 构建期求解成静态表；WMO 短语/图标映射抄自其 MeasurePhrase / MeasureIcon Substitute。

use super::{draw_text, draw_text_at};
use crate::canvas::Canvas;
use crate::design::{rects::weather as R, slots::weather as S};
use crate::feed::{nice_ceiling, wind_dir_label};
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

    // ---- 三日预报表 ----
    draw_text(f, l.texts[S::H_DATE], "日期", theme::RAIN_DIM);
    draw_text(f, l.texts[S::H_WEATHER], "天气", theme::RAIN_DIM);
    draw_text(f, l.texts[S::H_HILO], "高 / 低", theme::RAIN_DIM);
    draw_text(f, l.texts[S::H_POP], "概率", theme::RAIN_DIM);
    // 三日预报 = 编译期行模板 + 运行时行号×pitch，行数由数据决定。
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
        // Lua 同款：有概率 → 只画蓝色量条；无概率/0% → 画整条淡色轨道。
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

    // ---- 信息格：湿度/雨量/风向 | 日出/日落/UV ----
    let hum = format!("{}%", fmt_int(wx.humidity));
    let rain = format!("{} mm", fmt_1(wx.rain_sum));
    let wind = format!(
        "{} {} km/h",
        wx.wind_dir.map(wind_dir_label).unwrap_or("--"),
        fmt_1(wx.wind),
    );
    let uv = fmt_1(wx.uv);
    let left = [
        (S::INFO0, "湿度", hum.as_str()),
        (S::INFO0 + 2, "雨量", rain.as_str()),
        (S::INFO0 + 4, "风向", wind.as_str()),
    ];
    for (base, label, value) in left {
        draw_text(f, l.texts[base], label, theme::RAIN_DIM);
        draw_text(f, l.texts[base + 1], value, theme::RAIN_WHITE);
    }
    let right = [
        (S::INFO0 + 6, "日出", wx.rise.as_str()),
        (S::INFO0 + 8, "日落", wx.set.as_str()),
        (S::INFO0 + 10, "UV", uv.as_str()),
    ];
    for (base, label, value) in right {
        draw_text(f, l.texts[base], label, theme::RAIN_DIM);
        draw_text(f, l.texts[base + 1], value, theme::RAIN_WHITE);
    }
    line(f, l.rects[R::SEP3]);

    // ---- 未来 2 小时降水图 ----
    draw_text(
        f,
        l.texts[S::CHART_TITLE],
        "未来 2 小时降水",
        theme::RAIN_PINK,
    );
    let peak = match wx.peak_mm {
        Some(mm) if mm > 0.0 => format!("峰值 {} mm", fmt_1(Some(mm))),
        Some(_) => "预计无降水".into(),
        None => "--".into(),
    };
    draw_text(f, l.texts[S::PEAK], &peak, theme::RAIN_DIM);

    let ceiling = wx.peak_mm.unwrap_or(0.0);
    let ceiling = if ceiling > 0.0 {
        nice_ceiling(ceiling)
    } else {
        1.0
    };
    for (k, sl) in wx.slots.iter().enumerate().take(8) {
        let pp = if sl.prob.is_some() {
            pop_text(sl.prob)
        } else {
            String::new()
        };
        draw_text(f, l.texts[S::SLOT_PROB0 + k], &pp, theme::RAIN_DIM);
        draw_text(f, l.texts[S::SLOT_TIME0 + k], &sl.time, theme::RAIN_DIM);
        // 柱：mm>0 → 高 = 槽高×比例（最小 2px），alpha 随比例加深（Lua 同款）
        let slot = l.rects[R::BAR0 + k];
        match sl.mm {
            Some(mm) if mm > 0.0 => {
                let ratio = (mm / ceiling).clamp(0.0, 1.0) as f32;
                let bh = (slot.h * ratio).max(2.0);
                let alpha = (120.0 + 135.0 * ratio).min(255.0) as u8;
                f.fill_rounded(
                    slot.x,
                    slot.y + slot.h - bh,
                    slot.w,
                    bh,
                    1.5,
                    with_alpha(theme::RAIN_BLUE, alpha),
                );
            }
            _ => {
                // 干槽：2px 暗色底座
                f.fill_rounded(
                    slot.x,
                    slot.y + slot.h - 2.0,
                    slot.w,
                    2.0,
                    1.0,
                    [198, 214, 234, 70],
                );
            }
        }
    }
    // 基线（白 40，1px）
    let chart = l.rects[R::CHART];
    f.stroke_polyline(
        &[
            (chart.x, chart.y + chart.h),
            (chart.x + chart.w, chart.y + chart.h),
        ],
        theme::RAIN_SEP,
        1.0,
    );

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
