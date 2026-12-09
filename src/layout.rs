//! 数据层：从宿主程序落盘的数据文件（如 VigorHub 的 `state.json`）解析出
//! 快照。**数据契约是纯 JSON 字段名**——框架不链接宿主的任何代码：
//!
//! - `sleeps[]`: `epoch_day,total_minutes,bed_minutes,wake_minutes,
//!   deep_minutes,light_minutes,rem_minutes`（分钟；bed/wake 是「当天第几分钟」）
//! - `usage[]`: `day,active_sec`（其余字段框架忽略）
//! - `screen_days[]`: `start_ms,end_ms`（UTC 毫秒，熄屏区间）
//!
//! 纯函数、可单测。换宿主程序时只要它写出这些字段，皮肤无需改动。

use serde::Deserialize;

use crate::timeutil::millis_to_local_epoch_day;

// ================================================================ 数据契约

#[derive(Deserialize, Default)]
#[serde(default)]
struct StateFile {
    sleeps: Vec<SleepNight>,
    usage: Vec<UsageRec>,
    screen_days: Vec<ScreenRec>,
    weather: Option<WeatherNow>,
    stocks: Vec<StockRec>,
}

/// 一晚睡眠（字段名与宿主 state.json 一致）。
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct SleepNight {
    pub epoch_day: i64,
    pub total_minutes: i64,
    pub bed_minutes: i64,
    pub wake_minutes: i64,
    pub deep_minutes: i64,
    pub light_minutes: i64,
    pub rem_minutes: i64,
}

impl SleepNight {
    /// 分钟偏移 → `HH:MM`（手机端存的是「当天第几分钟」时刻，可能超一天，归一化）。
    pub fn clock(minutes: i64) -> String {
        let m = minutes.rem_euclid(1440);
        format!("{:02}:{:02}", m / 60, m % 60)
    }
}

#[derive(Deserialize)]
struct UsageRec {
    day: i64,
    active_sec: i64,
}

#[derive(Deserialize)]
struct ScreenRec {
    start_ms: i64,
    end_ms: i64,
}

/// 天气快照（宿主 vigorhub 每 30 分钟拉一次 Open-Meteo 写进 state.json）。
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct WeatherNow {
    pub city: String,
    /// 天气文本（如「多云」），宿主已由 WMO code 映射成中文。
    pub text: String,
    pub temp_c: f64,
    pub feels_c: f64,
    pub humidity: u8,
    pub wind_kmh: f64,
    pub hi_c: f64,
    pub lo_c: f64,
}

/// 一条行情快照（宿主交易时段每 3 分钟拉一次腾讯行情）。
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct StockRec {
    #[allow(dead_code)]
    pub symbol: String,
    pub name: String,
    pub price: f64,
    /// 涨跌幅 %（正=涨）。
    pub change_pct: f64,
}

// ================================================================ 快照

/// 皮肤可见的轻量快照。所有推导只依赖快照 + 本地时间。
#[derive(Clone, Debug, Default)]
pub struct WidgetSnapshot {
    pub sleeps: Vec<SleepNight>,
    /// (epoch_day, 当天总活跃秒数)，已按天聚合。
    pub usage_days: Vec<(i64, i64)>,
    /// 最近一段屏幕熄屏/手机闲置区间 (start_ms, end_ms)。
    pub screen_last: Option<(i64, i64)>,
    /// 天气（宿主没拉到过 = None，皮肤渲染空态）。
    pub weather: Option<WeatherNow>,
    /// 行情列表（按宿主关注列表顺序）。
    pub stocks: Vec<StockRec>,
    /// 抓快照时的 UTC 毫秒时间戳。
    pub now_millis: i64,
}

impl WidgetSnapshot {
    /// 今天（本地时区 epochDay）。usage 的 day 键就是本地口径，必须对齐。
    pub fn today(&self) -> i64 {
        millis_to_local_epoch_day(self.now_millis)
    }

    /// 今天是周几（周一=0 … 周日=6）。
    pub fn weekday(&self) -> i64 {
        (self.today() + 3).rem_euclid(7)
    }

    /// 两份快照的**可见数据**是否相同（忽略抓取时刻 `now_millis`）。
    ///
    /// 宿主 state.json 里的连接状态/日志行等字段变化也会让文件字节改变，
    /// 但那些不参与卡片绘制——只有这里列出的数据变了才值得重绘。
    pub fn data_eq(&self, other: &WidgetSnapshot) -> bool {
        self.sleeps == other.sleeps
            && self.usage_days == other.usage_days
            && self.screen_last == other.screen_last
            && self.weather == other.weather
            && self.stocks == other.stocks
    }
}

/// 从数据文件解析快照。文件不存在/解析失败返回 None（渲染空态）。
pub fn load_snapshot(path: &std::path::Path) -> Option<WidgetSnapshot> {
    let text = std::fs::read_to_string(path).ok()?;
    let f: StateFile = serde_json::from_str(&text).ok()?;
    Some(grab(&f))
}

fn grab(f: &StateFile) -> WidgetSnapshot {
    let mut by_day: std::collections::HashMap<i64, i64> = std::collections::HashMap::new();
    for u in &f.usage {
        *by_day.entry(u.day).or_insert(0) += u.active_sec;
    }
    let mut usage_days: Vec<(i64, i64)> = by_day.into_iter().collect();
    usage_days.sort_unstable();
    let screen_last = f
        .screen_days
        .iter()
        .filter(|d| d.end_ms > d.start_ms)
        .max_by_key(|d| d.start_ms)
        .map(|d| (d.start_ms, d.end_ms));
    let now_millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    WidgetSnapshot {
        sleeps: f.sleeps.clone(),
        usage_days,
        screen_last,
        weather: f.weather.clone(),
        stocks: f.stocks.clone(),
        now_millis,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timeutil::ymd_to_epoch_day;

    #[test]
    fn snapshot_today_is_local() {
        let day = ymd_to_epoch_day(2026, 12, 6);
        let mut s = WidgetSnapshot::default();
        s.now_millis = (day * 86_400 + 17 * 3600) * 1000;
        assert_eq!(s.today(), day + 1);
        assert_eq!(s.weekday(), 0); // 2026-12-07 是周一
    }

    #[test]
    fn parses_vigorhub_state_json_subset() {
        // 模拟 VigorHub state.json：多余字段必须被忽略
        let raw = r#"{
            "phone_ip": "192.0.2.20",
            "widgets_enabled": true,
            "sleeps": [
                {"epoch_day": 20761, "total_minutes": 699, "score": 88,
                 "bed_minutes": 1390, "wake_minutes": 420,
                 "deep_minutes": 175, "light_minutes": 350, "rem_minutes": 174,
                 "awake_minutes": 0}
            ],
            "usage": [
                {"day": 20761, "source": "desktop", "app": "code", "active_sec": 3600},
                {"day": 20761, "source": "abc123", "app": "wechat", "active_sec": 1200}
            ],
            "screen_days": [
                {"day": 20761, "source": "abc123", "start_ms": 1000, "end_ms": 2000, "kind": "phone-idle"}
            ]
        }"#;
        let f: StateFile = serde_json::from_str(raw).unwrap();
        let s = grab(&f);
        assert_eq!(s.sleeps.len(), 1);
        assert_eq!(s.sleeps[0].total_minutes, 699);
        assert_eq!(s.usage_days, vec![(20761, 4800)]);
        assert_eq!(s.screen_last, Some((1000, 2000)));
    }

    #[test]
    fn clock_normalizes_overflow_minutes() {
        assert_eq!(SleepNight::clock(1390), "23:10");
        assert_eq!(SleepNight::clock(420), "07:00");
    }
}
