//! 「Clash 流量」卡片的数据源：读宿主（vigorhub）写好的快照文件。
//!
//! 采集与累计由宿主的 `clash` 模块负责（纯 Rust，**不依赖 node / python
//! 等运行时**）：它读 Clash Verge 订阅响应头 `subscription-userinfo` 的
//! 机场计费计数（只含走代理节点的流量，不含 DIRECT 直连），按本地日期累计
//! 「今日流量」，写到 `%LOCALAPPDATA%\vigorhub\clash_traffic.json`。
//!
//! 本模块只负责按节奏读回这份快照、内容变了就置脏位，让引擎重绘这一张卡
//! ——与行情 / 天气的数据自抓是同一套机制（见 [`crate::feed`]）。

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use serde::Deserialize;

/// 快照文件名（与宿主约定）。
const SNAPSHOT_FILE: &str = "clash_traffic.json";
/// 读取间隔（秒）。宿主每 5 分钟写一次，这里读快一点只为尽快看到新值。
const POLL_SECS: u64 = 10;

/// 一份流量快照（只取卡片要用的字段；宿主文件里的其余字段忽略）。
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct ClashSnapshot {
    /// 今日累计上行（字节）。
    pub up_bytes: u64,
    /// 今日累计下行（字节）。
    pub down_bytes: u64,
    /// 提醒阈值（字节）。
    pub threshold_bytes: u64,
    /// 今天是否已经提醒过。
    pub alerted: bool,
    /// 快照时刻（UTC 毫秒）。
    pub updated_ms: i64,
}

impl ClashSnapshot {
    /// 今日累计总量（上行 + 下行）。
    pub fn total(&self) -> u64 {
        self.up_bytes.saturating_add(self.down_bytes)
    }
}

static SNAPSHOT: Mutex<Option<ClashSnapshot>> = Mutex::new(None);

/// 当前快照（克隆）。宿主还没写过 → None（卡片画空态）。
pub fn snapshot() -> Option<ClashSnapshot> {
    SNAPSHOT.lock().unwrap().clone()
}

/// 离屏渲染/布局验收（`dump_card_renders` 测试）注入样例数据用；
/// 正常运行不调用（数据只由读取线程写入）。
pub(crate) fn inject_for_render(snap: Option<ClashSnapshot>) {
    *SNAPSHOT.lock().unwrap() = snap;
}

/// 快照文件路径（宿主数据目录 = state.json 所在目录）。
fn snapshot_path() -> Option<PathBuf> {
    crate::CONFIG.get().map(|c| c.data_dir.join(SNAPSHOT_FILE))
}

/// 读回宿主的快照；内容变了才置脏位（避免每轮都重绘整卡）。
fn poll_once() {
    let Some(path) = snapshot_path() else {
        return;
    };
    let Ok(bytes) = std::fs::read(&path) else {
        return;
    };
    let Ok(s) = serde_json::from_slice::<ClashSnapshot>(&bytes) else {
        return;
    };
    let mut g = SNAPSHOT.lock().unwrap();
    if g.as_ref() == Some(&s) {
        return;
    }
    *g = Some(s);
    crate::feed::mark_dirty(crate::feed::DIRTY_CLASH);
}

/// 后台读取线程（进程生命周期内一直跑）。
pub fn start() {
    std::thread::Builder::new()
        .name("glassdeck-clash".into())
        .spawn(|| {
            // 先读一次：卡片首帧就能拿到今日累计值，而不是停在空态。
            poll_once();
            loop {
                std::thread::sleep(Duration::from_secs(POLL_SECS));
                poll_once();
            }
        })
        .expect("spawn clash thread");
}

/// 字节数 → 「1.86 GB」这种口径（与宿主同口径）。
pub fn human_bytes(b: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let v = b as f64;
    if v >= GB {
        format!("{:.2} GB", v / GB)
    } else if v >= MB {
        format!("{:.1} MB", v / MB)
    } else if v >= KB {
        format!("{:.0} KB", v / KB)
    } else {
        format!("{b} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_total_is_up_plus_down() {
        let s = ClashSnapshot {
            up_bytes: 100,
            down_bytes: 250,
            ..Default::default()
        };
        assert_eq!(s.total(), 350);
    }

    #[test]
    fn parses_host_snapshot_subset() {
        // 宿主文件里还有 day / last_up_total / version 等卡片不关心的字段，反序列化要忽略。
        let raw = br#"{"up_bytes":10,"down_bytes":20,"threshold_bytes":2147483648,
                       "alerted":false,"updated_ms":1798160000000,"day":17981,
                       "last_up_total":123,"last_down_total":456,"version":2}"#;
        let s: ClashSnapshot = serde_json::from_slice(raw).expect("parse");
        assert_eq!(s.up_bytes, 10);
        assert_eq!(s.down_bytes, 20);
        assert_eq!(s.threshold_bytes, 2147483648);
        assert!(!s.alerted);
        assert_eq!(s.updated_ms, 1798160000000);
    }

    #[test]
    fn missing_fields_fall_back_to_defaults() {
        let s: ClashSnapshot = serde_json::from_slice(b"{}").expect("parse");
        assert_eq!(s.total(), 0);
        assert_eq!(s.threshold_bytes, 0);
    }

    #[test]
    fn human_bytes_uses_binary_units() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(2 * 1024 * 1024), "2.0 MB");
        assert_eq!(human_bytes(2 * 1024 * 1024 * 1024), "2.00 GB");
    }
}
