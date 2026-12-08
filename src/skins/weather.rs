//! 皮肤「天气」：Rainmeter WeatherDetailed（320×372）同款布局。
//!
//! 大图标 + 蓝色大温度 + 天气短语 + 三日预报表（概率量条）+
//! 湿度/雨量/风向/日出/日落/UV 信息格 + 未来 2 小时降水柱状图。
//! 数据来自 [`crate::feed`]（Open-Meteo，卡片自抓）。
//!
//! 布局坐标抄自 `mine_monitor/Weather/WeatherDetailed.ini`；
//! WMO 短语/图标映射抄自其 MeasurePhrase / MeasureIcon Substitute。

use super::{center_x, right_x};
use crate::canvas::Canvas;
use crate::feed::{nice_ceiling, wind_dir_label};
use crate::theme;

/// 卡内布局（96dpi 逻辑像素，与 ini 的 Meter 坐标一致）。
const RIGHT: f32 = 304.0;
const SEP1: f32 = 92.0;
const SEP2: f32 = 192.0;
const SEP3: f32 = 254.0;
/// 三日预报行的 y（表头 98）。
const FC_ROWS: [f32; 3] = [116.0, 142.0, 168.0];
/// 量条的 y（行文字下方 15px）。
const GAUGE_ROWS: [f32; 3] = [131.0, 157.0, 183.0];
const GAUGE_LEFT: f32 = 272.0;
const GAUGE_W: f32 = 32.0;
const GAUGE_H: f32 = 3.0;
/// 信息格三行的 y。
const INFO_ROWS: [f32; 3] = [200.0, 217.0, 234.0];
/// 降水图：8 槽中心 x（34 起步 36 间距）、基线 330、最高 294。
const SLOT_CX: [f32; 8] = [34.0, 70.0, 106.0, 142.0, 178.0, 214.0, 250.0, 286.0];
const BAR_W: f32 = 18.0;
const CHART_BASE: f32 = 330.0;
const CHART_TOP: f32 = 294.0;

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

pub fn draw(f: &mut dyn Canvas, _snap: &crate::layout::WidgetSnapshot, size: (f32, f32)) {
    let (w, h) = size;
    // 深色玻璃底（ini: CardFill=12,18,28,0 是给 FrostedGlass 亚克力留的透明；
    // layered 模式没有系统模糊，theme::WX_CARD_BG 提了 alpha 保证可读）
    f.fill_rounded(0.0, 0.0, w, h, theme::CARD_RADIUS, theme::WX_CARD_BG);
    f.stroke_rounded(
        0.5,
        0.5,
        w - 1.0,
        h - 1.0,
        theme::CARD_RADIUS,
        theme::WX_CARD_BORDER,
        1.0,
    );

    let Some(wx) = crate::feed::weather() else {
        f.text(20.0, 8.0, "…", 34.0, false, theme::RAIN_PINK);
        f.text(20.0, 70.0, "等待数据…", 12.0, false, theme::RAIN_DIM);
        return;
    };

    // ---- 顶部：图标 / 温度 / 体感 / 短语 ----
    f.text(
        20.0,
        8.0,
        &wmo_icon(wx.code).to_string(),
        34.0,
        false,
        theme::RAIN_PINK,
    );
    // ini: Text=#ValTemp##TempUnit#，TempUnit=°C（fmt 已带一位小数）
    let temp = format!("{}C", temp_label(wx.temp));
    f.text(
        right_x(&temp, 28.0, RIGHT),
        4.0,
        &temp,
        28.0,
        true,
        theme::RAIN_BLUE,
    );
    let feels = format!("体感 {}", temp_label(wx.feels));
    f.text(
        right_x(&feels, 10.0, RIGHT),
        44.0,
        &feels,
        10.0,
        false,
        theme::RAIN_DIM,
    );
    let phrase = wmo_phrase(wx.code);
    f.text(
        center_x(phrase, 18.0, 160.0),
        60.0,
        phrase,
        18.0,
        true,
        theme::RAIN_RED,
    );
    line(f, 16.0, SEP1, 304.0, SEP1);

    // ---- 三日预报表 ----
    for (label, x, align_right) in [
        ("日期", 16.0, false),
        ("天气", 94.0, false),
        ("高 / 低", 262.0, true),
        ("概率", RIGHT, true),
    ] {
        let lx = if align_right {
            right_x(label, 9.0, x)
        } else {
            x
        };
        f.text(lx, 98.0, label, 9.0, false, theme::RAIN_DIM);
    }
    for (i, d) in wx.days.iter().enumerate() {
        let y = FC_ROWS[i];
        f.text(16.0, y, &d.date, 10.0, false, theme::RAIN_WHITE);
        f.text(
            64.0,
            y - 2.0,
            &wmo_icon(d.code).to_string(),
            15.0,
            false,
            theme::RAIN_PINK,
        );
        f.text(94.0, y, wmo_phrase(d.code), 10.0, false, theme::RAIN_WHITE);
        let tl = format!("{}/{}", temp_label(d.hi), temp_label(d.lo));
        f.text(184.0, y + 1.0, &tl, 9.0, false, theme::RAIN_WHITE);
        let pt = pop_text(d.pop);
        f.text(
            right_x(&pt, 10.0, RIGHT),
            y,
            &pt,
            10.0,
            false,
            theme::RAIN_BLUE,
        );
        // 量条：轨道（白 30） + 填充（蓝 220，宽 = 32×概率，最小 2）
        let gy = GAUGE_ROWS[i];
        // Lua 同款：有概率 → 只画蓝色量条；无概率/0% → 画整条淡色轨道。
        match d.pop {
            Some(p) if p > 0.0 => {
                let w = (GAUGE_W * (p / 100.0) as f32).clamp(2.0, GAUGE_W);
                f.fill_rounded(
                    GAUGE_LEFT,
                    gy,
                    w,
                    GAUGE_H,
                    1.5,
                    with_alpha(theme::RAIN_BLUE, 220),
                );
            }
            _ => {
                f.fill_rounded(GAUGE_LEFT, gy, GAUGE_W, GAUGE_H, 1.5, [255, 255, 255, 30]);
            }
        }
    }
    line(f, 16.0, SEP2, 304.0, SEP2);

    // ---- 信息格：湿度/雨量/风向 | 日出/日落/UV ----
    let hum = format!("{}%", fmt_int(wx.humidity));
    let rain = format!("{} mm", fmt_1(wx.rain_sum));
    let wind = format!(
        "{} {} km/h",
        wx.wind_dir.map(wind_dir_label).unwrap_or("--"),
        fmt_1(wx.wind),
    );
    let uv = fmt_1(wx.uv);
    for (i, (label, value)) in [
        ("湿度", hum.as_str()),
        ("雨量", rain.as_str()),
        ("风向", wind.as_str()),
    ]
    .iter()
    .enumerate()
    {
        let y = INFO_ROWS[i];
        f.text(
            right_x(label, 10.0, 43.0),
            y,
            label,
            10.0,
            false,
            theme::RAIN_DIM,
        );
        f.text(47.0, y, value, 10.0, false, theme::RAIN_WHITE);
    }
    for (i, (label, value)) in [
        ("日出", wx.rise.as_str()),
        ("日落", wx.set.as_str()),
        ("UV", uv.as_str()),
    ]
    .iter()
    .enumerate()
    {
        let y = INFO_ROWS[i];
        f.text(
            right_x(label, 10.0, 179.0),
            y,
            label,
            10.0,
            false,
            theme::RAIN_DIM,
        );
        f.text(183.0, y, value, 10.0, false, theme::RAIN_WHITE);
    }
    line(f, 16.0, SEP3, 304.0, SEP3);

    // ---- 未来 2 小时降水图 ----
    f.text(16.0, 262.0, "未来 2 小时降水", 10.0, true, theme::RAIN_PINK);
    let peak = match wx.peak_mm {
        Some(mm) if mm > 0.0 => format!("峰值 {} mm", fmt_1(Some(mm))),
        Some(_) => "预计无降水".into(),
        None => "--".into(),
    };
    f.text(
        right_x(&peak, 9.0, RIGHT),
        263.0,
        &peak,
        9.0,
        false,
        theme::RAIN_DIM,
    );

    let ceiling = wx.peak_mm.unwrap_or(0.0);
    let ceiling = if ceiling > 0.0 {
        nice_ceiling(ceiling)
    } else {
        1.0
    };
    for (k, sl) in wx.slots.iter().enumerate() {
        let cx = SLOT_CX[k];
        // 概率标签（y=280）与时间标签（y=334）
        let pp = if sl.prob.is_some() {
            pop_text(sl.prob)
        } else {
            String::new()
        };
        if !pp.is_empty() {
            f.text(
                center_x(&pp, 8.0, cx),
                280.0,
                &pp,
                8.0,
                false,
                theme::RAIN_DIM,
            );
        }
        if !sl.time.is_empty() {
            f.text(
                center_x(&sl.time, 8.0, cx),
                334.0,
                &sl.time,
                8.0,
                false,
                theme::RAIN_DIM,
            );
        }
        // 柱：mm>0 → 高 = 36×比例（最小 2px），alpha 随比例加深（Lua 同款）
        match sl.mm {
            Some(mm) if mm > 0.0 => {
                let ratio = (mm / ceiling).clamp(0.0, 1.0) as f32;
                let bh = ((CHART_BASE - CHART_TOP) * ratio).max(2.0);
                let alpha = (120.0 + 135.0 * ratio).min(255.0) as u8;
                f.fill_rounded(
                    cx - BAR_W / 2.0,
                    CHART_BASE - bh,
                    BAR_W,
                    bh,
                    1.5,
                    with_alpha(theme::RAIN_BLUE, alpha),
                );
            }
            _ => {
                // 干槽：2px 暗色底座
                f.fill_rounded(
                    cx - BAR_W / 2.0,
                    CHART_BASE - 2.0,
                    BAR_W,
                    2.0,
                    1.0,
                    [198, 214, 234, 70],
                );
            }
        }
    }
    // 基线（白 40，1px）
    line(f, 16.0, CHART_BASE, 304.0, CHART_BASE);

    // ---- 页脚：位置 · 更新时间 ----
    let foot = format!("{} · {} 更新", wx.area, hhmm(wx.fetched_ms));
    f.text(
        center_x(&foot, 9.0, 160.0),
        352.0,
        &foot,
        9.0,
        false,
        theme::RAIN_DIM,
    );
}

/// 水平分隔线。
fn line(f: &mut dyn Canvas, x0: f32, y0: f32, x1: f32, y1: f32) {
    f.stroke_polyline(&[(x0, y0), (x1, y1)], theme::RAIN_SEP, 1.0);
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
