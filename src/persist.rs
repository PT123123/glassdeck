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
    /// **每张卡**的背景偏好（皮肤 id → "layered"/"acrylic"）。
    /// 缺省条目 = 跟随全局 `backdrop`；右键菜单里的亚克力开关按卡切换，
    /// 每张卡片可以各自不同。
    #[serde(default, skip_serializing_if = "std::collections::HashMap::is_empty")]
    pub card_backdrop: std::collections::HashMap<String, String>,
    /// **每张卡**的层级偏好（皮肤 id → "desktop"/"topmost"）。
    /// 缺省条目 = 跟随全局 `z_mode`；右键菜单里的置顶开关按卡切换。
    #[serde(default, skip_serializing_if = "std::collections::HashMap::is_empty")]
    pub card_z: std::collections::HashMap<String, String>,
    /// 用户单独退出的组件（皮肤 id）。启动时不再建窗；
    /// 任一存活卡片的右键菜单提供「恢复已关闭的组件」。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub card_hidden: Vec<String>,
    /// 高性能模式：数据更新不主动重绘，卡片保持上一帧；鼠标点/滚卡片时才
    /// 用最新数据补一帧。None = 默认开（旧存档/首次启动同样默认开）；
    /// Some(false) = 用户手动关掉，恢复按数据变化重绘。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_mode: Option<bool>,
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

    /// 高性能模式是否开启；旧存档没有这个字段时默认开。
    pub fn game_mode(&self) -> bool {
        self.game_mode.unwrap_or(true)
    }

    /// 右键菜单切换高性能模式；落盘后下次启动沿用。
    pub fn set_game_mode(&mut self, on: bool) {
        self.game_mode = Some(on);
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

    /// 某张卡片的背景偏好；None = 跟随全局 `backdrop`。
    pub fn card_backdrop(&self, id: &str) -> Option<super::Backdrop> {
        match self.card_backdrop.get(id).map(|s| s.as_str()) {
            Some("layered") => Some(super::Backdrop::Layered),
            Some("acrylic") => Some(super::Backdrop::Acrylic),
            _ => None,
        }
    }

    /// 写入某张卡片的背景偏好（右键菜单单卡切换）。
    pub fn set_card_backdrop(&mut self, id: &str, b: super::Backdrop) {
        self.card_backdrop.insert(id.to_string(), b.key().to_string());
    }

    /// 该组件是否被用户单独退出。
    pub fn card_hidden(&self, id: &str) -> bool {
        self.card_hidden.iter().any(|h| h == id)
    }

    /// 记录/恢复组件退出状态（按皮肤 id）。
    pub fn set_card_hidden(&mut self, id: &str, hidden: bool) {
        self.card_hidden.retain(|h| h != id);
        if hidden {
            self.card_hidden.push(id.to_string());
        }
    }

    /// 某张卡片的层级偏好；None = 跟随全局 `z_mode`。
    pub fn card_z(&self, id: &str) -> Option<ZMode> {
        match self.card_z.get(id).map(|s| s.as_str()) {
            Some("desktop") => Some(ZMode::Desktop),
            Some("topmost") => Some(ZMode::Topmost),
            _ => None,
        }
    }

    /// 写入某张卡片的层级偏好（右键菜单单卡置顶开关）。
    pub fn set_card_z(&mut self, id: &str, m: ZMode) {
        self.card_z.insert(id.to_string(), m.key().to_string());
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
    // 单卡配置只认当前注册表里的皮肤 id；全部卡片都被标成「退出」时
    // 清空——否则下次启动一张卡都不建，用户没有任何入口恢复。
    store
        .card_hidden
        .retain(|id| skins::SKINS.iter().any(|s| s.id == id));
    if store.card_hidden.len() >= skins::SKINS.len() {
        store.card_hidden.clear();
    }
    store.card_backdrop.retain(|id, mode| {
        skins::SKINS.iter().any(|s| s.id == id)
            && matches!(mode.as_str(), "layered" | "acrylic")
    });
    store.card_z.retain(|id, mode| {
        skins::SKINS.iter().any(|s| s.id == id)
            && matches!(mode.as_str(), "desktop" | "topmost")
    });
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
    fn game_mode_defaults_on_and_roundtrips() {
        let mut store = store_from("{}");
        assert!(store.game_mode());
        store.set_game_mode(false);
        let text = serde_json::to_string(&store).unwrap();
        let back: WidgetPosStore = serde_json::from_str(&text).unwrap();
        assert!(!back.game_mode());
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

    #[test]
    fn per_card_backdrop_roundtrips_and_follows_global_by_default() {
        let s = store_from(r#"{"v":5,"positions":{},"backdrop":"acrylic"}"#);
        let n = normalize_store(s, |_, _| true);
        assert_eq!(n.card_backdrop("weather"), None); // 缺省跟随全局
        let mut n2 = n.clone();
        n2.set_card_backdrop("weather", super::super::Backdrop::Layered);
        n2.set_card_backdrop("stock", super::super::Backdrop::Acrylic);
        let json = serde_json::to_string(&n2).unwrap();
        let roundtrip = normalize_store(
            serde_json::from_str(&json).unwrap(),
            |_, _| true,
        );
        assert_eq!(
            roundtrip.card_backdrop("weather"),
            Some(super::super::Backdrop::Layered)
        );
        assert_eq!(
            roundtrip.card_backdrop("stock"),
            Some(super::super::Backdrop::Acrylic)
        );
        // 未知 id / 非法值在归一化时清掉
        let mut junk = n2.clone();
        junk.card_backdrop.insert("nope".into(), "acrylic".into());
        junk.card_backdrop.insert("sleep".into(), "glass".into());
        let junk = normalize_store(junk, |_, _| true);
        assert_eq!(junk.card_backdrop("nope"), None);
        assert_eq!(junk.card_backdrop("sleep"), None);
        assert_eq!(
            junk.card_backdrop("weather"),
            Some(super::super::Backdrop::Layered)
        );
    }

    #[test]
    fn card_z_per_card_roundtrip_and_validation() {
        // 缺省跟随全局；显式单卡偏好可各自不同并持久化。
        let s = store_from(r#"{"v":5,"positions":{},"z_mode":"desktop"}"#);
        let n = normalize_store(s, |_, _| true);
        assert_eq!(n.card_z("weather"), None);
        let mut n2 = n.clone();
        n2.set_card_z("weather", ZMode::Topmost);
        n2.set_card_z("stock", ZMode::Desktop);
        let json = serde_json::to_string(&n2).unwrap();
        let back = normalize_store(serde_json::from_str(&json).unwrap(), |_, _| true);
        assert_eq!(back.card_z("weather"), Some(ZMode::Topmost));
        assert_eq!(back.card_z("stock"), Some(ZMode::Desktop));
        assert_eq!(back.z_mode(), ZMode::Desktop); // 全局缺省不受影响
        // 未知 id / 非法值在归一化时清掉
        let mut junk = n2.clone();
        junk.card_z.insert("nope".into(), "topmost".into());
        junk.card_z.insert("sleep".into(), "floating".into());
        let junk = normalize_store(junk, |_, _| true);
        assert_eq!(junk.card_z("nope"), None);
        assert_eq!(junk.card_z("sleep"), None);
        assert_eq!(junk.card_z("weather"), Some(ZMode::Topmost));
    }

    #[test]
    fn card_hidden_roundtrip_and_everything_hidden_is_reset() {
        let mut s = store_from(r#"{"v":5,"positions":{}}"#);
        s.set_card_hidden("fragment", true);
        s.set_card_hidden("sleep", true);
        assert!(s.card_hidden("fragment") && s.card_hidden("sleep"));
        assert!(!s.card_hidden("weather"));
        s.set_card_hidden("fragment", false);
        assert!(!s.card_hidden("fragment"));
        let json = serde_json::to_string(&s).unwrap();
        let back = normalize_store(serde_json::from_str(&json).unwrap(), |_, _| true);
        assert!(back.card_hidden("sleep"));
        // 全部卡片退出 = 存档死锁防护：下次启动必须至少有一张卡可恢复
        let mut all = store_from(r#"{"v":5,"positions":{}}"#);
        for spec in skins::SKINS {
            all.set_card_hidden(spec.id, true);
        }
        let n = normalize_store(all, |_, _| true);
        assert!(n.card_hidden.is_empty());
    }
}
