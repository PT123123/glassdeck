//! 皮肤「行情」：Rainmeter 桌面看盘卡（250×165）同款布局。
//!
//! 单只股票 + 大字现价 + 涨跌红绿 + 分时/日K 走势线（渐变填充）+
//! 开高低 + 港股交易时段状态 + 相对刷新时间。数据来自 [`crate::feed`]
//! （东方财富 API，卡片自抓，滚轮切分时/日K，右键菜单换股票）。
//!
//! 布局坐标抄自 `mine/Stock_0700_走势_乱码修复版.ini`，颜色抄自其 Variables。

use super::right_x;
use crate::canvas::Canvas;
use crate::feed::{market_key, TrendMode};
use crate::theme;

/// 卡内布局（96dpi 逻辑像素，与 ini 的 Meter 坐标一致）。
const PAD: f32 = 14.0;
const RIGHT: f32 = 236.0;
const PRICE_Y: f32 = 28.0;
const CHANGE_Y: f32 = 64.0;
const CHART_X: f32 = 12.0;
const CHART_Y: f32 = 82.0;
const CHART_W: f32 = 226.0;
const CHART_H: f32 = 44.0;
const OHLC_Y: f32 = 130.0;
const FOOT_Y: f32 = 146.0;

/// 涨跌幅 → 颜色（涨红 / 跌绿 / 平灰，ini: UpColor/DownColor/FlatColor）。
pub fn trend_color(pct: Option<f64>) -> [u8; 4] {
    match pct {
        Some(p) if p > 0.0 => theme::STOCK_UP,
        Some(p) if p < 0.0 => theme::STOCK_DOWN,
        _ => theme::STOCK_FLAT,
    }
}

/// 相对刷新时间（与 Lua 的 ValUpd 一致）→「x分钟前」/「刚刚」。
pub fn refresh_age_text(elapsed_ms: i64) -> String {
    let s = (elapsed_ms / 1000).max(0);
    if s < 60 {
        "刚刚".into()
    } else if s < 3600 {
        format!("{}分钟前", s / 60)
    } else if s < 86_400 {
        format!("{}小时前", s / 3600)
    } else {
        format!("{}天前", s / 86_400)
    }
}

/// 模式标签：分时 / 日K 60（ini 的 MeasureModeLabel）。
pub fn mode_label(mode: TrendMode, limit: usize) -> String {
    match mode {
        TrendMode::Intraday => "分时".into(),
        TrendMode::Daily => format!("日K {limit}"),
    }
}

/// 走势点 → 卡片绝对坐标（含 prev_close 参与定标 + 15% 留白，Lua Redraw 同款）。
/// 返回 `(points, baseline_y)`；点数 <2 时返回 None。
pub fn chart_points(vals: &[f64], prev_close: Option<f64>) -> Option<(Vec<(f32, f32)>, f32)> {
    let pts = crate::feed::sample_series(vals, 80);
    if pts.len() < 2 {
        return None;
    }
    let mut lo = pts[0];
    let mut hi = pts[0];
    for v in &pts {
        if *v < lo {
            lo = *v;
        }
        if *v > hi {
            hi = *v;
        }
    }
    // 昨收也参与定标，让基线可见（Lua 同款）
    if let Some(p) = prev_close {
        if p > 0.0 {
            lo = lo.min(p);
            hi = hi.max(p);
        }
    }
    let mut pad = (hi - lo) * 0.15;
    if pad < 0.3 {
        pad = 0.3;
    }
    let (lo, hi) = (lo - pad, hi + pad);
    let span = (hi - lo).max(1e-9);
    let n = pts.len();
    let map = |v: f64| -> f32 {
        let y = CHART_H - ((v - lo) / span) as f32 * CHART_H;
        y.clamp(0.0, CHART_H)
    };
    let points: Vec<(f32, f32)> = pts
        .iter()
        .enumerate()
        .map(|(i, v)| {
            (
                CHART_X + (i as f32) / (n - 1) as f32 * CHART_W,
                CHART_Y + map(*v),
            )
        })
        .collect();
    let baseline = prev_close
        .filter(|p| *p > 0.0)
        .map(|p| CHART_Y + map(p))
        .unwrap_or_else(|| pts.first().map(|v| CHART_Y + map(*v)).unwrap_or(CHART_Y));
    Some((points, baseline))
}

pub fn draw(f: &mut dyn Canvas, _snap: &crate::layout::WidgetSnapshot, size: (f32, f32)) {
    let (w, h) = size;
    // 玻璃底（ini: CardFill=246,250,255,42 / CardStroke=255,255,255,110）
    f.fill_rounded(0.0, 0.0, w, h, theme::CARD_RADIUS, theme::STOCK_CARD_BG);
    f.stroke_rounded(
        0.5,
        0.5,
        w - 1.0,
        h - 1.0,
        theme::CARD_RADIUS,
        theme::STOCK_CARD_BORDER,
        1.0,
    );

    let card = crate::feed::stock();
    let Some(card) = card else {
        f.text(PAD, 9.0, "行情", 11.0, true, theme::RAIN_WHITE);
        f.text(PAD, 40.0, "连接中…", 12.0, false, theme::RAIN_DIM);
        return;
    };
    let c = trend_color(card.pct);

    // 第 1 行：名称 / 交易状态
    let header = format!("{}  {}", card.name, card.code);
    f.text(PAD, 9.0, &header, 11.0, true, theme::RAIN_WHITE);
    let now = crate::feed::now_secs();
    let (status, status_color) = match market_key(now) {
        "PRE" => ("盘前", theme::RAIN_DIM),
        "LIVE" => ("盘中", theme::STOCK_UP),
        "LUNCH" => ("午休", theme::RAIN_DIM),
        _ => ("已收盘", theme::RAIN_DIM),
    };
    f.text(
        right_x(status, 9.0, RIGHT),
        10.0,
        status,
        9.0,
        false,
        status_color,
    );

    // 第 2 行：大字现价（Rainmeter 的 Lua 会把价格也染成涨跌色）
    let price = format!("{} {}", card.currency, fmt2(card.price));
    f.text(PAD, PRICE_Y, &price, 24.0, true, c);

    // 第 3 行：涨跌额 + 涨跌幅
    let change = match (card.chg, card.pct) {
        (Some(a), Some(p)) => format!("{a:+.2}   {p:+.2}%"),
        (_, Some(p)) => format!("{p:+.2}%"),
        _ => "连接中".into(),
    };
    f.text(PAD, CHANGE_Y, &change, 11.0, true, c);

    // 走势线 + 渐变填充 + 昨收基线
    match chart_points(&card.trend, card.prev_close) {
        Some((points, baseline)) => {
            f.fill_area_gradient(
                &points,
                CHART_Y + CHART_H,
                with_alpha(c, 75),
                with_alpha(c, 0),
            );
            f.stroke_polyline(&points, with_alpha(c, 240), 1.6);
            // 昨收基线（Lua：白 75 alpha，0.7 宽）
            f.stroke_polyline(
                &[(CHART_X, baseline), (CHART_X + CHART_W, baseline)],
                [255, 255, 255, 75],
                0.7,
            );
        }
        None => {
            // 空态：中间一条暗线（Lua 同款）
            let mid = CHART_Y + CHART_H / 2.0;
            f.stroke_polyline(
                &[(CHART_X, mid), (CHART_X + CHART_W, mid)],
                with_alpha(theme::STOCK_FLAT, 90),
                1.0,
            );
        }
    }

    // 第 4 行：开 / 高 / 低
    let ohlc = format!(
        "开 {}   高 {}   低 {}",
        fmt2(card.open),
        fmt2(card.high),
        fmt2(card.low)
    );
    f.text(PAD, OHLC_Y, &ohlc, 9.0, false, theme::RAIN_DIM);

    // 第 5 行：模式（左，粉） / 刷新时间（右）
    let label = mode_label(card.mode, card.limit);
    f.text(PAD, FOOT_Y, &label, 9.0, false, theme::RAIN_PINK);
    let age = refresh_age_text(now * 1000 - card.fetched_ms);
    let foot = format!("{age}刷新");
    f.text(
        right_x(&foot, 9.0, RIGHT),
        FOOT_Y,
        &foot,
        9.0,
        false,
        theme::RAIN_DIM,
    );
}

/// 价格统一两位小数；None → `--`。
fn fmt2(v: Option<f64>) -> String {
    match v {
        Some(v) => format!("{v:.2}"),
        None => "--".into(),
    }
}

/// 透明度替换（走渐变淡出 / 暗线用）。
fn with_alpha(c: [u8; 4], a: u8) -> [u8; 4] {
    [c[0], c[1], c[2], a]
}

// ================================================================ 测试

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_follows_sign() {
        assert_eq!(trend_color(Some(0.4)), theme::STOCK_UP);
        assert_eq!(trend_color(Some(-0.4)), theme::STOCK_DOWN);
        assert_eq!(trend_color(Some(0.0)), theme::STOCK_FLAT);
        assert_eq!(trend_color(None), theme::STOCK_FLAT);
    }

    #[test]
    fn age_text() {
        assert_eq!(refresh_age_text(30_000), "刚刚");
        assert_eq!(refresh_age_text(90_000), "1分钟前");
        assert_eq!(refresh_age_text(7_200_000), "2小时前");
        assert_eq!(refresh_age_text(90_000_000), "1天前");
    }

    #[test]
    fn mode_labels() {
        assert_eq!(mode_label(TrendMode::Intraday, 60), "分时");
        assert_eq!(mode_label(TrendMode::Daily, 60), "日K 60");
    }

    #[test]
    fn chart_maps_price_to_pixels() {
        // 两点：424 → 底部，428 → 顶部；prev=426 居中
        let (pts, base) = chart_points(&[424.0, 428.0], Some(426.0)).unwrap();
        assert_eq!(pts.len(), 2);
        assert!((pts[0].0 - CHART_X).abs() < 1e-4);
        assert!((pts[1].0 - (CHART_X + CHART_W)).abs() < 1e-4);
        assert!(pts[0].1 > pts[1].1, "price up → y down");
        // 426 恰在 424..428 中点 → 基线在图中间
        assert!((base - (CHART_Y + CHART_H / 2.0)).abs() < 0.6);
        // 单点画不了
        assert!(chart_points(&[424.0], None).is_none());
    }
}
