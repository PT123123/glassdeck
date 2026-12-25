//! 数据自抓（**Rainmeter 同款**）：皮肤卡片自己直连行情/天气 API，
//! 不依赖宿主喂数据。行情走东方财富（quote + 分时 + 日K），天气走
//! Open-Meteo（当前 + 三日预报 + 15 分钟降水）。
//!
//! 模型与 Rainmeter 插件一致：
//! - 后台线程轮询（行情 60s / 日K 1800s / 天气 1800s），成功后置 DIRTY 位，
//!   引擎主循环发现后重绘；
//! - 滚轮切 分时↔日K（偏好随 `feed_prefs.json` 落盘）；
//! - 右键菜单切换股票（预设列表）。
//!
//! 解析函数全部是纯函数（JSON 字符串进 → 视图模型出），离线可测。

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

// ================================================================ 视图模型

/// 走势模式。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrendMode {
    /// 当日分时。
    Intraday,
    /// 日 K（`limit` 根）。
    Daily,
}

/// 行情卡数据（一只股票的完整视图）。
#[derive(Clone, Debug)]
pub struct StockCard {
    /// 东方财富 secid（如 `116.00700` = 腾讯控股）。
    pub secid: String,
    pub name: String,
    pub code: String,
    /// 计价前缀：港股 `HK$`，A 股 `¥`。
    pub currency: &'static str,
    pub price: Option<f64>,
    pub prev_close: Option<f64>,
    pub chg: Option<f64>,
    pub pct: Option<f64>,
    pub open: Option<f64>,
    pub high: Option<f64>,
    pub low: Option<f64>,
    pub mode: TrendMode,
    pub limit: usize,
    /// 走势点（已降采样 ≤80 个，保持首尾）。
    pub trend: Vec<f64>,
    /// 本轮数据抓取时刻（UTC 毫秒）——「x分钟前刷新」。
    pub fetched_ms: i64,
}

/// 一天预报。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FcDay {
    /// `MM/DD`（Open-Meteo 的 daily.time 截取）。
    pub date: String,
    pub code: i64,
    pub hi: Option<f64>,
    pub lo: Option<f64>,
    /// 降水概率 %（0..100）。
    pub pop: Option<f64>,
}

/// 未来 2 小时降水的一个 15 分钟槽位。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PrecipSlot {
    /// `HH:MM`。
    pub time: String,
    pub mm: Option<f64>,
    pub prob: Option<f64>,
}

/// 天气卡数据（Open-Meteo 详细布局的全部字段）。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WeatherFull {
    /// 位置说明（如「广州 · 黄埔区 · 开源大道东」）。String 以便缓存到磁盘。
    pub area: String,
    pub code: i64,
    pub is_day: bool,
    pub temp: Option<f64>,
    pub feels: Option<f64>,
    pub humidity: Option<f64>,
    pub wind: Option<f64>,
    /// 风向角（度）。
    pub wind_dir: Option<i64>,
    /// 当前降水量 mm。
    pub precip: Option<f64>,
    pub rise: String,
    pub set: String,
    pub uv: Option<f64>,
    /// 今日降水总量 mm。
    pub rain_sum: Option<f64>,
    pub days: [FcDay; 3],
    pub slots: [PrecipSlot; 8],
    /// 8 槽位里的最大降水量（None = 无降水数据）。
    pub peak_mm: Option<f64>,
    pub fetched_ms: i64,
}

// ================================================================ 偏好

/// 滚轮/菜单产生的偏好（股票 + 模式），随 `feed_prefs.json` 落盘。
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct FeedPrefs {
    pub secid: String,
    pub name: String,
    pub mode: TrendMode,
    /// 天气城市名（见 [`CITIES`]；空/未知 = 广州）。
    #[serde(default)]
    pub city: String,
}

impl Default for FeedPrefs {
    fn default() -> Self {
        FeedPrefs {
            // 与 Rainmeter StockState.inc 一致：腾讯控股。
            secid: "116.00700".into(),
            name: "腾讯控股".into(),
            mode: TrendMode::Intraday,
            city: "广州".into(),
        }
    }
}

fn prefs_path() -> Option<std::path::PathBuf> {
    crate::CONFIG
        .get()
        .map(|c| c.data_dir.join("feed_prefs.json"))
}

fn load_prefs() -> FeedPrefs {
    let Some(p) = prefs_path() else {
        return FeedPrefs::default();
    };
    std::fs::read(&p)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_prefs(p: &FeedPrefs) {
    if let Some(path) = prefs_path() {
        if let Ok(b) = serde_json::to_vec_pretty(p) {
            let _ = std::fs::write(path, b);
        }
    }
}

/// 最后一次成功抓到的天气：重启/切游戏后先顶上，别显示“等待数据”。
fn weather_cache_path() -> Option<std::path::PathBuf> {
    crate::CONFIG
        .get()
        .map(|c| c.data_dir.join("feed_weather.json"))
}

fn load_weather_cache() -> Option<WeatherFull> {
    let path = weather_cache_path()?;
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn save_weather_cache(w: &WeatherFull) {
    if let Some(path) = weather_cache_path() {
        if let Ok(bytes) = serde_json::to_vec_pretty(w) {
            let _ = std::fs::write(path, bytes);
        }
    }
}

// ================================================================ 预设股票

/// 右键菜单「切换股票」的预设列表（与 Rainmeter StockMenu.ini 同款）。
pub const PRESETS: &[(&str, &str)] = &[
    ("116.00700", "腾讯控股"),
    ("1.600519", "贵州茅台"),
    ("0.000001", "平安银行"),
    ("116.09988", "阿里巴巴"),
    ("116.03690", "美团"),
    ("105.AAPL", "苹果"),
];

// ================================================================ 城市预设

/// 天气卡可切换的城市（右键菜单「切换城市」）。
///
/// `area` 会直接画在卡片页脚，字符必须都在字形图集里
/// （新增城市文案后跑 `just glyphs` 重建图集并提交）。
pub struct CityPreset {
    /// 城市名：菜单显示 + `feed_prefs.json` 的偏好键。
    pub name: &'static str,
    /// 卡片页脚的位置说明。
    pub area: &'static str,
    pub lat: f64,
    pub lon: f64,
}

/// 城市列表（与 Rainmeter WeatherMenu 同款：预设列表而非任意输入）。
pub const CITIES: &[CityPreset] = &[
    CityPreset {
        name: "广州",
        area: "广州 · 黄埔区 · 开源大道东",
        lat: 23.1706011,
        lon: 113.5278958,
    },
    CityPreset {
        name: "北京",
        area: "北京",
        lat: 39.9042,
        lon: 116.4074,
    },
    CityPreset {
        name: "上海",
        area: "上海",
        lat: 31.2304,
        lon: 121.4737,
    },
    CityPreset {
        name: "杭州",
        area: "杭州",
        lat: 30.2741,
        lon: 120.1551,
    },
    CityPreset {
        name: "成都",
        area: "成都",
        lat: 30.5728,
        lon: 104.0668,
    },
    CityPreset {
        name: "深圳",
        area: "深圳",
        lat: 22.5431,
        lon: 114.0579,
    },
    CityPreset {
        name: "南京",
        area: "南京",
        lat: 32.0603,
        lon: 118.7969,
    },
    CityPreset {
        name: "武汉",
        area: "武汉",
        lat: 30.5928,
        lon: 114.3055,
    },
];

/// 按偏好键（城市名）找预设；未知/空 → 默认广州。
pub fn city_by_name(name: &str) -> &'static CityPreset {
    CITIES
        .iter()
        .find(|c| c.name == name)
        .unwrap_or(&CITIES[0])
}

/// secid → 计价前缀。116 = 港股，105 = 美股，其余 A 股。
pub fn currency_of(secid: &str) -> &'static str {
    if secid.starts_with("116.") {
        "HK$"
    } else if secid.starts_with("105.") {
        "$"
    } else {
        "¥"
    }
}

// ================================================================ HTTP 抓取

/// 带超时与 UA 的 GET（ureq 阻塞式，只在后台线程调用）。
///
/// 优先复用系统代理（本机没有直连出口）；没有代理/显式 HTTPS_PROXY 时直连。
fn http_get(url: &str) -> Result<String, String> {
    let mut builder = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(10))
        .user_agent("Mozilla/5.0");
    #[cfg(windows)]
    let proxy = crate::platform::system_proxy_url();
    #[cfg(not(windows))]
    let proxy: Option<String> = None;
    let proxy = std::env::var("HTTPS_PROXY")
        .ok()
        .filter(|p| !p.trim().is_empty())
        .or(proxy);
    if let Some(proxy) = proxy {
        if let Ok(p) = ureq::Proxy::new(proxy) {
            builder = builder.proxy(p);
        }
    }
    let agent = builder.build();
    let resp = agent.get(url).call().map_err(|e| format!("{url}: {e}"))?;
    resp.into_string().map_err(|e| format!("read body: {e}"))
}

const QUOTE_URL: &str = "https://push2.eastmoney.com/api/qt/stock/get?secid={SECID}&fltt=2&fields=f43,f44,f45,f46,f57,f58,f60,f86,f169,f170";
const INTRADAY_URL: &str = "https://push2his.eastmoney.com/api/qt/stock/trends2/get?secid={SECID}&fields1=f1,f2,f3,f4,f5,f6,f7,f8&fields2=f51,f52,f53,f54,f55,f56,f57,f58&ndays=1&iscr=0";
const DAILY_URL: &str = "https://push2his.eastmoney.com/api/qt/stock/kline/get?secid={SECID}&fields1=f1,f2,f3&fields2=f51,f52,f53,f54,f55,f56,f57,f58&klt=101&fqt=1&end=20500101&lmt={LIMIT}";
/// Open-Meteo 请求（经纬度按当前城市偏好拼接，见 [`CITIES`]）。
fn weather_url(city: &CityPreset) -> String {
    format!(
        "https://api.open-meteo.com/v1/forecast?latitude={}&longitude={}\
         &current=temperature_2m,relative_humidity_2m,apparent_temperature,precipitation,\
         weather_code,wind_speed_10m,wind_direction_10m,is_day\
         &daily=weather_code,temperature_2m_max,temperature_2m_min,sunrise,sunset,\
         precipitation_probability_max,precipitation_sum,uv_index_max\
         &minutely_15=precipitation,precipitation_probability\
         &timezone=auto&forecast_days=3&wind_speed_unit=kmh",
        city.lat, city.lon
    )
}

/// 卡片位置说明（与 Rainmeter ini 的 AreaName 一致；广州为默认城市）。
pub const WEATHER_AREA: &str = "广州 · 黄埔区 · 开源大道东";

// ================================================================ 解析（纯函数）

/// 东方财富数值字段：fltt=2 时是小数，停牌等场景是 `"-"` 字符串。
fn jnum(v: &serde_json::Value, key: &str) -> Option<f64> {
    let f = v.get(key)?;
    match f {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// 从 quote 响应里抽取 `data` 下的关键字段
/// （东财 `qt/stock/get` 的字段直接挂在 `data` 上，没有再包一层 `stock`）。
pub fn parse_quote(raw: &str) -> Option<(String, String, StockQuote)> {
    let v: serde_json::Value = serde_json::from_str(raw).ok()?;
    let s = v.get("data")?;
    let code = s.get("f57")?.as_str()?.to_string();
    let name = s.get("f58")?.as_str()?.to_string();
    let q = StockQuote {
        price: jnum(s, "f43"),
        high: jnum(s, "f44"),
        low: jnum(s, "f45"),
        open: jnum(s, "f46"),
        prev_close: jnum(s, "f60"),
        ts_ms: jnum(s, "f86").map(|t| (t * 1000.0) as i64),
        chg: jnum(s, "f169"),
        pct: jnum(s, "f170"),
    };
    Some((code, name, q))
}

/// quote 的数值部分。
#[derive(Clone, Debug, Default)]
pub struct StockQuote {
    pub price: Option<f64>,
    pub high: Option<f64>,
    pub low: Option<f64>,
    pub open: Option<f64>,
    pub prev_close: Option<f64>,
    pub ts_ms: Option<i64>,
    pub chg: Option<f64>,
    pub pct: Option<f64>,
}

/// 从分时（trends）/ 日K（klines）响应里抽取价格序列。
/// 两者的行都是 CSV 字符串，价格都在第 3 列（1-based）：
/// 分时 `2026-12-08 09:30,开,价,高,低,量,额,均`；日K `日期,开,收,高,低,...`。
/// 返回 (价格序列, 最后一行时间/日期)。
pub fn parse_series(raw: &str) -> Option<(Vec<f64>, String)> {
    let v: serde_json::Value = serde_json::from_str(raw).ok()?;
    let d = v.get("data")?;
    let arr = d.get("trends").or_else(|| d.get("klines"))?.as_array()?;
    let mut vals = Vec::with_capacity(arr.len());
    let mut last_time = String::new();
    for row in arr {
        let s = row.as_str()?;
        let mut parts = s.split(',');
        let time = parts.next().unwrap_or("").to_string();
        // 第 3 列（0-based 2）= 价格：分时「时间,开,现价,...」/ 日K「日期,开,收,...」
        parts.next(); // 跳过开盘价
        let price = parts
            .next()
            .and_then(|p| p.parse::<f64>().ok())
            .filter(|v| *v > 0.0);
        if let Some(p) = price {
            vals.push(p);
            last_time = time.rsplit(' ').next().unwrap_or(&time).to_string();
        }
    }
    Some((vals, last_time))
}

/// 降采样到 ≤80 点（保持首尾），与 Rainmeter StockTrend.lua 的 sample() 一致。
pub fn sample_series(vals: &[f64], max: usize) -> Vec<f64> {
    let n = vals.len();
    if n <= max {
        return vals.to_vec();
    }
    let step = n.div_ceil(max);
    let mut out: Vec<f64> = (0..n).step_by(step).map(|i| vals[i]).collect();
    let last = vals[n - 1];
    if *out.last().unwrap() != last {
        out.push(last);
    }
    out
}

/// 风向角 → 八方位（与 Rainmeter MeasureWindDir 的正则分段一致）。
pub fn wind_dir_label(deg: i64) -> &'static str {
    let d = deg.rem_euclid(360);
    match d {
        0..=22 | 338..=359 => "北",
        23..=67 => "东北",
        68..=112 => "东",
        113..=157 => "东南",
        158..=202 => "南",
        203..=247 => "西南",
        248..=292 => "西",
        _ => "西北",
    }
}

/// 好看的降水坐标轴上限（与 Lua niceCeiling 一致）。
pub fn nice_ceiling(v: f64) -> f64 {
    if v <= 0.0 {
        return 0.1;
    }
    for s in [
        0.2, 0.5, 1.0, 2.0, 3.0, 5.0, 8.0, 10.0, 15.0, 20.0, 30.0, 50.0, 100.0,
    ] {
        if v <= s {
            return s;
        }
    }
    100.0
}

/// 解析 Open-Meteo 详细响应。`now_local` 传「城市本地时间」的
/// `YYYY-MM-DDTHH:MM`（用于从 15 分钟序列里找到当前槽位）；
/// `now_ms` 是 UTC 毫秒（刷新时间戳）；`area` 是卡片的城市说明文案。
pub fn parse_open_meteo(
    raw: &str,
    now_local_slot: Option<&str>,
    now_ms: i64,
    area: &'static str,
) -> Result<WeatherFull, String> {
    let v: serde_json::Value = serde_json::from_str(raw).map_err(|e| e.to_string())?;
    let cur = v.get("current").ok_or("no current")?;
    let gnum = |obj: &serde_json::Value, k: &str| jnum(obj, k);
    let code = gnum(cur, "weather_code").unwrap_or(0.0) as i64;
    let is_day = gnum(cur, "is_day").unwrap_or(1.0) > 0.0;

    // ---- 三日预报 ----
    let daily = v.get("daily").ok_or("no daily")?;
    let arr = |obj: &serde_json::Value, k: &str| -> Vec<serde_json::Value> {
        obj.get(k)
            .and_then(|x| x.as_array())
            .cloned()
            .unwrap_or_default()
    };
    let dates = arr(daily, "time");
    let mut days: [FcDay; 3] = Default::default();
    for (i, d) in days.iter_mut().enumerate() {
        let full_date = dates
            .get(i)
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        // "2026-12-08" → "12/08"（与 Lua shortDate 一致）
        d.date = if full_date.len() >= 10 {
            format!("{}/{}", &full_date[5..7], &full_date[8..10])
        } else {
            full_date
        };
        d.code = arr(daily, "weather_code")
            .get(i)
            .and_then(|x| x.as_f64())
            .unwrap_or(0.0) as i64;
        d.hi = arr(daily, "temperature_2m_max")
            .get(i)
            .and_then(|x| x.as_f64());
        d.lo = arr(daily, "temperature_2m_min")
            .get(i)
            .and_then(|x| x.as_f64());
        d.pop = arr(daily, "precipitation_probability_max")
            .get(i)
            .and_then(|x| x.as_f64());
    }

    // ---- 未来 2 小时降水（8 × 15min，从当前槽位开始）----
    let mut slots: [PrecipSlot; 8] = Default::default();
    let mut peak = None;
    if let Some(m15) = v.get("minutely_15") {
        let times = arr(m15, "time");
        let mm = arr(m15, "precipitation");
        let prob = arr(m15, "precipitation_probability");
        // 定位当前槽位
        let mut idx = None;
        if let Some(key) = now_local_slot {
            for (i, t) in times.iter().enumerate() {
                if t.as_str() == Some(key) {
                    idx = Some(i);
                    break;
                }
            }
        }
        if idx.is_none() {
            // 兜底：current.time 就是当前槽位
            let cur_time = cur.get("time").and_then(|x| x.as_str()).unwrap_or("");
            for (i, t) in times.iter().enumerate() {
                if t.as_str() == Some(cur_time) {
                    idx = Some(i);
                    break;
                }
            }
        }
        if let Some(idx) = idx {
            let mut max_mm = 0.0f64;
            let mut any = false;
            for k in 0..8 {
                let i = idx + k;
                let time = times
                    .get(i)
                    .and_then(|x| x.as_str())
                    .and_then(|t| t.split('T').nth(1))
                    .unwrap_or("")
                    .to_string();
                let m = mm.get(i).and_then(|x| x.as_f64());
                let p = prob.get(i).and_then(|x| x.as_f64());
                if let Some(m) = m {
                    any = true;
                    max_mm = max_mm.max(m);
                }
                slots[k] = PrecipSlot {
                    time,
                    mm: m,
                    prob: p,
                };
            }
            peak = if any { Some(max_mm) } else { None };
        }
    }

    Ok(WeatherFull {
        area: area.to_string(),
        code,
        is_day,
        temp: gnum(cur, "temperature_2m"),
        feels: gnum(cur, "apparent_temperature"),
        humidity: gnum(cur, "relative_humidity_2m"),
        wind: gnum(cur, "wind_speed_10m"),
        wind_dir: gnum(cur, "wind_direction_10m").map(|d| d as i64),
        precip: gnum(cur, "precipitation"),
        rise: arr(daily, "sunrise")
            .first()
            .and_then(|x| x.as_str())
            .and_then(|s| s.split('T').nth(1))
            .unwrap_or("--:--")
            .to_string(),
        set: arr(daily, "sunset")
            .first()
            .and_then(|x| x.as_str())
            .and_then(|s| s.split('T').nth(1))
            .unwrap_or("--:--")
            .to_string(),
        uv: arr(daily, "uv_index_max").first().and_then(|x| x.as_f64()),
        rain_sum: arr(daily, "precipitation_sum")
            .first()
            .and_then(|x| x.as_f64()),
        days,
        slots,
        peak_mm: peak,
        fetched_ms: now_ms,
    })
}

// ================================================================ 港股交易时段

/// 港交所交易时段（UTC 时间戳秒，内部换算东八区）：PRE / LIVE / LUNCH / CLOSED。
/// 与 Rainmeter StockTrend.lua 的 marketKey() 同口径。
pub fn market_key(epoch_secs_utc: i64) -> &'static str {
    use crate::timeutil::LOCAL_UTC_OFFSET_SECS;
    let local = epoch_secs_utc + LOCAL_UTC_OFFSET_SECS;
    let m = local.rem_euclid(86_400) / 60;
    let wd = (local.div_euclid(86_400) + 4).rem_euclid(7); // epoch day 0 是周四
    if wd == 6 || wd == 0 {
        return "CLOSED";
    }
    match m {
        540..=569 => "PRE",
        570..=719 => "LIVE",
        720..=779 => "LUNCH",
        780..=959 => "LIVE",
        _ => "CLOSED",
    }
}

/// 当前 UTC 秒。
pub fn now_secs() -> i64 {
    now_ms().div_euclid(1000)
}

// ================================================================ 全局存储

struct FeedInner {
    prefs: FeedPrefs,
    stock: Option<StockCard>,
    weather: Option<WeatherFull>,
    next_quote: Instant,
    next_series: Instant,
    next_weather: Instant,
}

static FEED: Mutex<Option<FeedInner>> = Mutex::new(None);
/// 引擎重绘的脏位（按数据来源）：行情 60s 轮询只该重绘行情卡，
/// 不该把五张卡整帧重画（2× DPI 下整帧 ~250ms，空闲 CPU 会被拉高）。
static DIRTY: AtomicU8 = AtomicU8::new(0);

/// [`take_dirty`] 的位：行情数据有新值。
pub const DIRTY_STOCK: u8 = 1;
/// [`take_dirty`] 的位：天气数据有新值。
pub const DIRTY_WEATHER: u8 = 2;
/// [`take_dirty`] 的位：歌词有新值（引擎侧另有歌词脏位，同值合并）。
pub const DIRTY_LYRICS: u8 = 4;
/// [`take_dirty`] 的位：Clash 流量有新值。
pub const DIRTY_CLASH: u8 = 8;

/// 离屏渲染/布局验收（`dump_card_renders` 测试）注入样例数据用；
/// 正常运行不调用（数据只由抓取线程写入）。
pub(crate) fn inject_for_render(stock: Option<StockCard>, weather: Option<WeatherFull>) {
    let mut g = FEED.lock().unwrap();
    let inner = g.get_or_insert_with(|| FeedInner {
        prefs: FeedPrefs::default(),
        stock: None,
        weather: None,
        next_quote: Instant::now(),
        next_series: Instant::now(),
        next_weather: Instant::now(),
    });
    inner.stock = stock;
    inner.weather = weather;
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn now_local_slot() -> String {
    use crate::timeutil::LOCAL_UTC_OFFSET_SECS;
    let secs = now_ms().div_euclid(1000) + LOCAL_UTC_OFFSET_SECS;
    let tod = secs.rem_euclid(86_400);
    // 对齐 15 分钟（与 Lua 的 e - e % 900 一致）
    let tod = tod - tod % 900;
    let day = ymd_of(secs.div_euclid(86_400));
    format!("{day}T{:02}:{:02}", tod / 3600, tod % 3600 / 60)
}

/// epoch 天数 → `YYYY-MM-DD`（本地口径）。
fn ymd_of(epoch_day: i64) -> String {
    crate::timeutil::epoch_day_to_iso(epoch_day)
}

/// 抓 quote（`fetch_series=false` 时沿用旧走势，避免 60s 轮询重复拉日K）。
/// 网络请求在锁外执行，绘制线程不会被阻塞。
fn fetch_quote(secid: &str, mode: TrendMode, fetch_series: bool) -> Option<StockCard> {
    let quote_url = QUOTE_URL.replace("{SECID}", secid);
    let raw = http_get(&quote_url).ok()?;
    let (code, name, q) = parse_quote(&raw)?;

    // 走势序列：分时 60s / 日K 1800s；模式或股票切换时立即重抓。
    let mut trend = None;
    if fetch_series {
        let url = match mode {
            TrendMode::Intraday => INTRADAY_URL.replace("{SECID}", secid),
            TrendMode::Daily => DAILY_URL.replace("{SECID}", secid).replace("{LIMIT}", "60"),
        };
        if let Ok(sraw) = http_get(&url) {
            trend = parse_series(&sraw).map(|(vals, _)| sample_series(&vals, 80));
        }
    }
    // 没重抓 / 抓失败：沿用同一只股票、同一模式下的旧走势。
    let trend = trend.unwrap_or_else(|| match stock() {
        Some(prev) if prev.secid == secid && prev.mode == mode => prev.trend,
        _ => Vec::new(),
    });

    Some(StockCard {
        currency: currency_of(secid),
        secid: secid.to_string(),
        name,
        code,
        price: q.price,
        prev_close: q.prev_close,
        chg: q.chg,
        pct: q.pct,
        open: q.open,
        high: q.high,
        low: q.low,
        mode,
        limit: 60,
        trend,
        fetched_ms: now_ms(),
    })
}

/// 抓一轮天气（锁外执行）。
fn fetch_weather(city: &CityPreset) -> Option<WeatherFull> {
    let raw = http_get(&weather_url(city)).ok()?;
    match parse_open_meteo(&raw, Some(&now_local_slot()), now_ms(), city.area) {
        Ok(w) => Some(w),
        Err(e) => {
            eprintln!("feed: weather parse: {e}");
            None
        }
    }
}

/// 后台轮询线程（进程生命周期内一直跑）。行情/天气失败会按原节奏重试。
pub fn start() {
    std::thread::Builder::new()
        .name("glassdeck-feed".into())
        .spawn(|| {
            let cached_weather = load_weather_cache();
            let has_cached_weather = cached_weather.is_some();
            {
                let mut g = FEED.lock().unwrap();
                let prefs = load_prefs();
                *g = Some(FeedInner {
                    next_quote: Instant::now(),
                    next_series: Instant::now(),
                    next_weather: Instant::now(),
                    prefs,
                    stock: None,
                    weather: cached_weather,
                });
            }
            // 缓存可能早于引擎首帧就绪：置一次脏位让引擎补画，否则高性能
            // 模式下首帧若赶在 feed 线程初始化之前，会一直停在等待占位。
            if has_cached_weather {
                DIRTY.fetch_or(DIRTY_WEATHER, Ordering::Relaxed);
            }
            loop {
                // 只在锁内领取任务并预占下一次时间，HTTP 全部在锁外跑。
                let claim = {
                    let mut g = FEED.lock().unwrap();
                    let Some(inner) = g.as_mut() else {
                        drop(g);
                        std::thread::sleep(Duration::from_secs(5));
                        continue;
                    };
                    let now = Instant::now();
                    let quote_due = inner.next_quote <= now;
                    let series_due = inner.next_series <= now;
                    let weather_due = inner.next_weather <= now;
                    if quote_due {
                        inner.next_quote = now + Duration::from_secs(60);
                    }
                    if series_due {
                        let ttl = match inner.prefs.mode {
                            TrendMode::Intraday => 60,
                            TrendMode::Daily => 1800,
                        };
                        inner.next_series = now + Duration::from_secs(ttl);
                    }
                    if weather_due {
                        inner.next_weather = now + Duration::from_secs(1800);
                    }
                    if quote_due || series_due || weather_due {
                        Some((
                            inner.prefs.secid.clone(),
                            inner.prefs.mode,
                            inner.prefs.city.clone(),
                            quote_due,
                            series_due,
                            weather_due,
                        ))
                    } else {
                        None
                    }
                };

                if let Some((secid, mode, city, quote_due, series_due, weather_due)) = claim {
                    if quote_due || series_due {
                        // 只在 quote 到期时沿用旧走势；series 到期必重抓。
                        if let Some(card) = fetch_quote(&secid, mode, series_due) {
                            let mut g = FEED.lock().unwrap();
                            if let Some(inner) = g.as_mut() {
                                if inner.prefs.secid == secid && inner.prefs.mode == mode {
                                    inner.stock = Some(card);
                                    DIRTY.fetch_or(DIRTY_STOCK, Ordering::Relaxed);
                                } else {
                                    // 抓取期间用户切了股票/模式：立刻重来。
                                    inner.next_quote = Instant::now();
                                    inner.next_series = Instant::now();
                                }
                            }
                        }
                    }
                    if weather_due {
                        let preset = city_by_name(&city);
                        let fetched = fetch_weather(preset);
                        let mut g = FEED.lock().unwrap();
                        if let Some(inner) = g.as_mut() {
                            if inner.prefs.city == city {
                                match fetched {
                                    Some(w) => {
                                        save_weather_cache(&w);
                                        inner.weather = Some(w);
                                        DIRTY.fetch_or(DIRTY_WEATHER, Ordering::Relaxed);
                                        inner.next_weather = Instant::now() + Duration::from_secs(1800);
                                    }
                                    None => {
                                        // 失败别等 30 分钟：60 秒后再试；缓存里的旧数据继续显示。
                                        inner.next_weather = Instant::now() + Duration::from_secs(60);
                                    }
                                }
                            } else {
                                // 抓取期间切了城市：立刻重来。
                                inner.next_weather = Instant::now();
                            }
                        }
                    }
                }
                std::thread::sleep(Duration::from_secs(5));
            }
        })
        .expect("spawn feed thread");
}

/// 引擎主循环每轮调用：取走重绘脏位（见 [`DIRTY_STOCK`] 等）。
pub fn take_dirty() -> u8 {
    DIRTY.swap(0, Ordering::Relaxed)
}

/// 置脏位（供其它数据源模块复用，例如 Clash 流量快照）。
pub fn mark_dirty(bits: u8) {
    DIRTY.fetch_or(bits, Ordering::Relaxed);
}

/// 当前行情卡数据（快照克隆）。
pub fn stock() -> Option<StockCard> {
    FEED.lock().unwrap().as_ref().and_then(|g| g.stock.clone())
}

/// 当前天气卡数据（快照克隆）。
pub fn weather() -> Option<WeatherFull> {
    FEED.lock()
        .unwrap()
        .as_ref()
        .and_then(|g| g.weather.clone())
}

/// 滚轮/菜单：切换 分时 ↔ 日K 并立即重抓。
pub fn cycle_mode() {
    let mut g = FEED.lock().unwrap();
    if let Some(inner) = g.as_mut() {
        inner.prefs.mode = match inner.prefs.mode {
            TrendMode::Intraday => TrendMode::Daily,
            TrendMode::Daily => TrendMode::Intraday,
        };
        inner.next_quote = Instant::now();
        inner.next_series = Instant::now();
        save_prefs(&inner.prefs);
    }
}

/// 菜单：切换股票并立即重抓。
pub fn set_stock(secid: &str, name: &str) {
    let mut g = FEED.lock().unwrap();
    if let Some(inner) = g.as_mut() {
        inner.prefs.secid = secid.to_string();
        inner.prefs.name = name.to_string();
        inner.next_quote = Instant::now();
        inner.next_series = Instant::now();
        save_prefs(&inner.prefs);
    }
}

/// 菜单：切换天气城市并立即重抓。
pub fn set_city(name: &str) {
    let mut g = FEED.lock().unwrap();
    if let Some(inner) = g.as_mut() {
        inner.prefs.city = name.to_string();
        inner.next_weather = Instant::now();
        save_prefs(&inner.prefs);
    }
}

/// 菜单勾选态用：当前偏好快照（feed 线程未起时给默认值）。
pub fn prefs_snapshot() -> FeedPrefs {
    FEED.lock()
        .unwrap()
        .as_ref()
        .map(|g| g.prefs.clone())
        .unwrap_or_default()
}

/// 菜单：只重抓行情。
pub fn refresh_stock() {
    let mut g = FEED.lock().unwrap();
    if let Some(inner) = g.as_mut() {
        inner.next_quote = Instant::now();
        inner.next_series = Instant::now();
    }
}

/// 菜单：只重抓天气。
pub fn refresh_weather() {
    let mut g = FEED.lock().unwrap();
    if let Some(inner) = g.as_mut() {
        inner.next_weather = Instant::now();
    }
}

/// 菜单：全部立即重抓。
pub fn refresh_all() {
    let mut g = FEED.lock().unwrap();
    if let Some(inner) = g.as_mut() {
        inner.next_quote = Instant::now();
        inner.next_series = Instant::now();
        inner.next_weather = Instant::now();
    }
}

// ================================================================ 测试

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn currency_by_secid() {
        assert_eq!(currency_of("116.00700"), "HK$");
        assert_eq!(currency_of("1.000001"), "¥");
        assert_eq!(currency_of("0.399001"), "¥");
        assert_eq!(currency_of("105.AAPL"), "$");
    }

    #[test]
    fn quote_parses_decimals_and_dash() {
        let raw = r#"{"data":{"f57":"00700","f58":"腾讯控股","f43":363.4,"f44":366.0,"f45":361.2,"f46":364.6,"f60":362.2,"f86":1797123600,"f169":1.2,"f170":0.3311}}"#;
        let (code, name, q) = parse_quote(raw).unwrap();
        assert_eq!(code, "00700");
        assert_eq!(name, "腾讯控股");
        assert_eq!(q.price, Some(363.4));
        assert_eq!(q.pct, Some(0.3311));
        // 停牌 "-"/null 都归 None
        let raw2 = r#"{"data":{"f57":"00700","f58":"x","f43":"-","f44":null}}"#;
        let (_, _, q2) = parse_quote(raw2).unwrap();
        assert_eq!(q2.price, None);
        assert_eq!(q2.high, None);
    }

    #[test]
    fn series_parses_intraday_and_daily() {
        let raw = r#"{"data":{"trends":["2026-12-08 09:30,425.0,424.6,425.2,424.4,100,42500,424.8","2026-12-08 09:35,424.6,426.0,426.2,424.5,80,34000,425.1"]}}"#;
        let (vals, last) = parse_series(raw).unwrap();
        assert_eq!(vals, vec![424.6, 426.0]);
        assert_eq!(last, "09:35");
        let raw2 = r#"{"data":{"klines":["2026-12-05,410.0,425.2,427.0,409.2,1,2,3","2026-12-08,424.0,423.5,426.0,422.0,1,2,3"]}}"#;
        let (vals2, last2) = parse_series(raw2).unwrap();
        assert_eq!(vals2, vec![425.2, 423.5]);
        assert_eq!(last2, "2026-12-08");
    }

    #[test]
    fn sample_keeps_first_and_last() {
        let v: Vec<f64> = (0..200).map(|i| i as f64).collect();
        let s = sample_series(&v, 80);
        assert!(s.len() <= 80);
        assert_eq!(s[0], 0.0);
        assert_eq!(*s.last().unwrap(), 199.0);
        assert_eq!(sample_series(&[1.0, 2.0], 80), vec![1.0, 2.0]);
    }

    #[test]
    fn wind_dir_eight_way() {
        assert_eq!(wind_dir_label(0), "北");
        assert_eq!(wind_dir_label(45), "东北");
        assert_eq!(wind_dir_label(90), "东");
        assert_eq!(wind_dir_label(180), "南");
        assert_eq!(wind_dir_label(270), "西");
        assert_eq!(wind_dir_label(315), "西北");
        assert_eq!(wind_dir_label(361), "北");
    }

    #[test]
    fn nice_ceiling_steps() {
        assert_eq!(nice_ceiling(0.0), 0.1);
        assert_eq!(nice_ceiling(0.3), 0.5);
        assert_eq!(nice_ceiling(1.4), 2.0);
        assert_eq!(nice_ceiling(12.0), 15.0);
        assert_eq!(nice_ceiling(999.0), 100.0);
    }

    #[test]
    fn market_sessions() {
        use crate::timeutil::ymd_to_epoch_day;
        // 2026-12-07 是周一
        let day = ymd_to_epoch_day(2026, 12, 7) * 86_400;
        // 09:50 本地（UTC+8）→ LIVE
        assert_eq!(market_key(day + 9 * 3600 + 50 * 60 - 8 * 3600), "LIVE");
        // 09:20 → PRE
        assert_eq!(market_key(day + 9 * 3600 + 20 * 60 - 8 * 3600), "PRE");
        // 12:30 → LUNCH
        assert_eq!(market_key(day + 12 * 3600 + 30 * 60 - 8 * 3600), "LUNCH");
        // 13:00 → LIVE
        assert_eq!(market_key(day + 13 * 3600 - 8 * 3600), "LIVE");
        // 17:00 → CLOSED
        assert_eq!(market_key(day + 17 * 3600 - 8 * 3600), "CLOSED");
        // 周六
        let sat = (ymd_to_epoch_day(2026, 12, 12)) * 86_400;
        assert_eq!(market_key(sat + 10 * 3600 - 8 * 3600), "CLOSED");
    }

    #[test]
    fn open_meteo_full_parse() {
        let raw = r#"{
          "utc_offset_seconds": 28800,
          "current": {"time":"2026-12-08T15:00","temperature_2m":21.4,"relative_humidity_2m":62,
                      "apparent_temperature":22.1,"precipitation":0.0,"weather_code":2,
                      "wind_speed_10m":12.4,"wind_direction_10m":90,"is_day":1},
          "daily": {
            "time":["2026-12-08","2026-12-09","2026-12-10"],
            "weather_code":[2,3,61],
            "temperature_2m_max":[26.1,24.0,22.2],
            "temperature_2m_min":[15.3,14.0,13.5],
            "sunrise":["2026-12-08T06:55"],
            "sunset":["2026-12-08T17:42"],
            "precipitation_probability_max":[10,40,80],
            "precipitation_sum":[0.0,1.2,5.6],
            "uv_index_max":[5.2,4.0,3.1]
          },
          "minutely_15": {
            "time":["2026-12-08T15:00","2026-12-08T15:15","2026-12-08T15:30","2026-12-08T15:45",
                    "2026-12-08T16:00","2026-12-08T16:15","2026-12-08T16:30","2026-12-08T16:45",
                    "2026-12-08T17:00","2026-12-08T17:15"],
            "precipitation":[0.0,0.2,0.5,0.0,0.0,0.0,0.0,0.0,0.0,0.0],
            "precipitation_probability":[0,30,55,10,0,0,0,0,0,0]
          }
        }"#;
        let w = parse_open_meteo(raw, Some("2026-12-08T15:00"), 0, WEATHER_AREA).unwrap();
        assert_eq!(w.area.as_str(), WEATHER_AREA);
        assert_eq!(w.temp, Some(21.4));
        assert_eq!(w.code, 2);
        assert!(w.is_day);
        assert_eq!(w.rise, "06:55");
        assert_eq!(w.set, "17:42");
        assert_eq!(w.uv, Some(5.2));
        assert_eq!(w.days[0].date, "12/08");
        assert_eq!(w.days[2].pop, Some(80.0));
        assert_eq!(w.slots[0].time, "15:00");
        assert_eq!(w.slots[1].mm, Some(0.2));
        assert_eq!(w.slots[2].prob, Some(55.0));
        assert_eq!(w.peak_mm, Some(0.5));
    }

    #[test]
    fn city_presets_and_lookup() {
        // 预设城市名唯一、经纬度在合理范围、默认广州。
        let mut names = std::collections::HashSet::new();
        for c in CITIES {
            assert!(names.insert(c.name), "duplicate city {}", c.name);
            assert!(c.lat.abs() < 90.0 && c.lon.abs() < 180.0);
            assert!(!c.area.is_empty());
        }
        assert_eq!(city_by_name("").name, "广州");
        assert_eq!(city_by_name("不存在").name, "广州");
        assert_eq!(city_by_name("北京").name, "北京");
        // 请求 URL 使用所选城市的坐标
        let beijing = city_by_name("北京");
        let url = weather_url(beijing);
        assert!(url.contains(&format!("latitude={}", beijing.lat)));
        assert!(url.contains(&format!("longitude={}", beijing.lon)));
    }

    #[test]
    fn feed_prefs_city_defaults_for_legacy_files() {
        // 旧版 feed_prefs.json（没有 city 键）也能反序列化，城市回落到广州。
        let legacy: FeedPrefs =
            serde_json::from_str(r#"{"secid":"116.00700","name":"腾讯控股","mode":"Intraday"}"#)
                .unwrap();
        assert_eq!(legacy.city, "");
        assert_eq!(city_by_name(&legacy.city).name, "广州");
        assert_eq!(FeedPrefs::default().city, "广州");
    }

    /// 菜单「切换城市」的命令路径：`set_city` 只改城市偏好（落盘在
    /// CONFIG 就绪时），并安排下一轮天气抓取。
    #[test]
    fn set_city_updates_prefs_in_memory() {
        // 初始化 FEED 但不抓网络（inject 只填偏好/占位）。
        crate::feed::inject_for_render(None, None);
        set_city("北京");
        let snap = prefs_snapshot();
        assert_eq!(snap.city, "北京");
        // 股票偏好不被城市切换影响。
        assert_eq!(snap.name, "腾讯控股");
        assert_eq!(city_by_name(&snap.city).name, "北京");
        // 切回未知城市名 = 广州默认（菜单只给预设，这里测兜底）。
        set_city("不存在的城市");
        assert_eq!(city_by_name(&prefs_snapshot().city).name, "广州");
    }
}
