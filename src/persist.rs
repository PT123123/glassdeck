//! 位置持久化（**物理屏幕绝对坐标**，v5 起按皮肤 id 存）。
//!
//! ```json
//! { "v": 5, "positions": { "fragment": [1203, 383], "sleep": [1880, 70] }, "z_mode": "desktop" }
//! ```
//! v4 及更早是固定 `fragment`/`sleep` 两个字段，读取时自动迁移。
//! 默认存档目录 = 宿主数据目录（`--data` 参数），与旧版 VigorHub 组件进程
//! 互为兼容：同一份 `widget_pos.json` 直接沿用，不丢位置。

use serde::{Deserialize, Serialize};

use super::skins;

/// 位置存档。
#[derive(Serialize, Deserialize, Clone, Default)]
pub struct WidgetPosStore {
    #[serde(default)]
    v: u32,
    /// 皮肤 id → (物理屏幕 x, y)。
    #[serde(default)]
    pub positions: std::collections::HashMap<String, (i32, i32)>,
    /// 层级模式："desktop"（紧贴桌面之上，默认）或 "topmost"（始终置顶）。
    #[serde(default)]
    pub z_mode: Option<String>,
    /// 背景合成偏好："layered" 或 "acrylic"（右键菜单切换后落盘）。
    /// 缺省 = 跟随宿主命令行（acrylic）。
    #[serde(default)]
    pub backdrop: Option<String>,
    /// 背景偏好的存档版本。1（或缺失）= 旧版本时代：那一版会**强制**把
    /// backdrop 写回 "layered"（亚克力下架期间），这个值不是用户选择，
    /// 读取时清掉让新默认（acrylic）生效。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    backdrop_v: Option<u32>,
    /// v4 兼容字段（读旧档用；写出时省略）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fragment: Option<(i32, i32)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sleep: Option<(i32, i32)>,
}

impl WidgetPosStore {
    pub fn z_mode(&self) -> ZMode {
        match self.z_mode.as_deref() {
            Some("topmost") => ZMode::Topmost,
            _ => ZMode::Desktop,
        }
    }

    pub fn set_z_mode(&mut self, m: ZMode) {
        self.z_mode = Some(m.key().to_string());
    }

    /// 用户显式选过的背景合成方式（右键菜单落盘）；None = 跟随宿主命令行。
    pub fn backdrop(&self) -> Option<super::Backdrop> {
        match self.backdrop.as_deref() {
            Some("layered") => Some(super::Backdrop::Layered),
            Some("acrylic") => Some(super::Backdrop::Acrylic),
            _ => None,
        }
    }

    pub fn set_backdrop(&mut self, b: super::Backdrop) {
        self.backdrop = Some(b.key().to_string());
        self.backdrop_v = Some(BACKDROP_VERSION);
    }
}

/// 背景偏好存档版本（见 `WidgetPosStore::backdrop_v`）。
const BACKDROP_VERSION: u32 = 2;

/// 卡片层级模式。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ZMode {
    /// 紧贴桌面之上、普通窗口之下（Rainmeter OnDesktop 同模型）。
    Desktop,
    /// 始终置顶（右键菜单切换）。
    Topmost,
}

impl ZMode {
    pub fn key(self) -> &'static str {
        match self {
            ZMode::Desktop => "desktop",
            ZMode::Topmost => "topmost",
        }
    }

    pub fn toggled(self) -> ZMode {
        match self {
            ZMode::Desktop => ZMode::Topmost,
            ZMode::Topmost => ZMode::Desktop,
        }
    }
}

const POS_VERSION: u32 = 5;

fn pos_path() -> std::path::PathBuf {
    crate::CONFIG
        .get()
        .map(|c| c.data_dir.join("widget_pos.json"))
        .unwrap_or_else(|| std::path::PathBuf::from("widget_pos.json"))
}

/// 位置是否落在某块真实显示器上（系统瞬态可能产生屏外垃圾坐标；
/// 这种值绝不能进持久化复原路径）。
#[cfg(windows)]
fn pos_on_monitor(x: i32, y: i32) -> bool {
    use windows::Win32::Foundation::POINT as WPoint;
    use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONULL};
    let pt = WPoint { x, y };
    let mon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONULL) };
    !mon.is_invalid()
}

/// 归一化：v4→v5 迁移；补齐缺失皮肤（默认位置）；无效坐标回退默认。
/// `valid` 可注入，便于单测（真实路径传 `pos_on_monitor`）。
pub fn normalize_store(
    mut store: WidgetPosStore,
    valid: impl Fn(i32, i32) -> bool,
) -> WidgetPosStore {
    // 仅 v4 的遗留字段语义与当前一致（物理屏幕坐标）；v3 及更早不可靠，回退默认。
    if store.v == 4 {
        if let Some(p) = store.fragment.take() {
            store.positions.entry("fragment".to_string()).or_insert(p);
        }
        if let Some(p) = store.sleep.take() {
            store.positions.entry("sleep".to_string()).or_insert(p);
        }
        store.v = POS_VERSION;
    }
    // 旧存档里的 backdrop 是「亚克力下架」时期程序强制写回的 layered，
    // 不代表用户选择：清掉，让当前默认（acrylic 真模糊）生效。
    if store.backdrop_v.unwrap_or(0) < BACKDROP_VERSION {
        store.backdrop = None;
        store.backdrop_v = Some(BACKDROP_VERSION);
    }
    for spec in skins::SKINS {
        let keep = store
            .positions
            .get(spec.id)
            .copied()
            .filter(|&(x, y)| valid(x, y));
        store
            .positions
            .insert(spec.id.to_string(), keep.unwrap_or(spec.default_pos));
    }
    store.fragment = None;
    store.sleep = None;
    store
}

/// 读档（并把归一化结果写回，缺字段/旧版本自动升级落盘）。
#[cfg(windows)]
pub fn load_pos_store() -> WidgetPosStore {
    let parsed: WidgetPosStore = std::fs::read_to_string(pos_path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let store = normalize_store(parsed, pos_on_monitor);
    let Ok(json) = serde_json::to_string_pretty(&store) else {
        return store.clone();
    };
    let _ = std::fs::write(pos_path(), json);
    store
}

#[cfg(windows)]
pub fn save_pos(store: &WidgetPosStore) {
    let Ok(json) = serde_json::to_string_pretty(store) else {
        return;
    };
    let _ = std::fs::write(pos_path(), json);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store_from(json: &str) -> WidgetPosStore {
        serde_json::from_str(json).unwrap()
    }

    fn default_of(id: &str) -> (i32, i32) {
        skins::SKINS
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.default_pos)
            .unwrap()
    }

    #[test]
    fn v4_archive_migrates_to_id_map() {
        let s = store_from(r#"{"v":4,"fragment":[1203,383],"sleep":[1880,70]}"#);
        let n = normalize_store(s, |_, _| true);
        assert_eq!(n.v, 5);
        assert_eq!(n.positions.get("fragment"), Some(&(1203, 383)));
        assert_eq!(n.positions.get("sleep"), Some(&(1880, 70)));
        // 兼容字段用完即弃，不会回写
        assert!(n.fragment.is_none() && n.sleep.is_none());
    }

    #[test]
    fn v3_archive_is_not_migrated() {
        // v3 的坐标语义与 v4/v5 不同（曾出现混合 DPI 垃圾值），不可信 → 默认
        let s = store_from(r#"{"v":3,"fragment":[-1800,1300],"sleep":[10,20]}"#);
        let n = normalize_store(s, |_, _| true);
        assert_eq!(n.positions.get("fragment"), Some(&default_of("fragment")));
        assert_eq!(n.positions.get("sleep"), Some(&default_of("sleep")));
    }

    #[test]
    fn missing_positions_fall_back_to_skin_defaults() {
        let s = store_from(r#"{"v":5,"positions":{"fragment":[10,10]}}"#);
        let n = normalize_store(s, |_, _| true);
        assert_eq!(n.positions.get("fragment"), Some(&(10, 10)));
        for spec in skins::SKINS {
            assert!(n.positions.contains_key(spec.id), "missing key {}", spec.id);
        }
        assert_eq!(n.positions.get("sleep"), Some(&default_of("sleep")));
    }

    #[test]
    fn invalid_position_is_replaced_and_legacy_fields_are_not_written() {
        let s = store_from(r#"{"v":5,"positions":{"fragment":[-99999,0],"sleep":[1880,70]}}"#);
        let n = normalize_store(s, |x, _| x > -5000);
        assert_eq!(n.positions.get("fragment"), Some(&default_of("fragment")));
        assert_eq!(n.positions.get("sleep"), Some(&(1880, 70)));
        let v: serde_json::Value = serde_json::to_value(&n).unwrap();
        assert_eq!(v["v"], 5);
        assert!(v.get("fragment").is_none());
        assert!(v.get("sleep").is_none());
    }

    #[test]
    fn backdrop_roundtrip_and_legacy_forced_layered_is_dropped() {
        // 旧存档（无 backdrop_v）：程序强制写回的 "layered" 不算用户选择
        let s = store_from(r#"{"v":5,"positions":{},"backdrop":"layered"}"#);
        let n = normalize_store(s, |_, _| true);
        assert_eq!(n.backdrop(), None);

        // 新版本显式选择：带上 backdrop_v，重启后仍然生效
        let mut n2 = n.clone();
        n2.set_backdrop(super::super::Backdrop::Layered);
        let json = serde_json::to_string(&n2).unwrap();
        let back: WidgetPosStore = serde_json::from_str(&json).unwrap();
        let back = normalize_store(back, |_, _| true);
        assert_eq!(back.backdrop(), Some(super::super::Backdrop::Layered));
    }

    #[test]
    fn z_mode_roundtrip_and_default() {
        let s = store_from(r#"{"v":5,"positions":{"fragment":[10,10]}}"#);
        let n = normalize_store(s, |_, _| true);
        assert_eq!(n.z_mode(), ZMode::Desktop); // 缺省 = 跟随桌面
        let mut n2 = n.clone();
        n2.set_z_mode(ZMode::Topmost);
        assert_eq!(n2.z_mode(), ZMode::Topmost);
        let v: serde_json::Value = serde_json::to_value(&n2).unwrap();
        assert_eq!(v["z_mode"], "topmost");
        // 旧版 VigorHub 的存档（无 z_mode 键）也能读
        let legacy = store_from(r#"{"v":5,"positions":{"fragment":[1,2],"sleep":[3,4]}}"#);
        assert_eq!(legacy.z_mode(), ZMode::Desktop);
    }
}
