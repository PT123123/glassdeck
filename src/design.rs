//! 编译期布局设计稿（build.rs 与运行时共用同一份规格）。
//!
//! 思路参考 Slint / Nuklear：皮肤只声明「有哪些元素、用什么字号、最坏文案
//! 多长」，**位置求解、文字度量、重叠校验全部在构建期完成**；`build.rs`
//! 把 1.0 / 1.25 / 1.5 三档结果写成 `OUT_DIR/layout_gen.rs` 的静态表，
//! 运行时只按档位查表绘制——没有控件树、没有布局递归、没有字宽估算。
//!
//! 坐标一律 96dpi 逻辑像素；各档位会把坐标吸附到该缩放下的设备像素网格
//! （`round(v * scale) / scale`），保证 125% / 150% 下 1px 线、15px 格子不虚。
//!
//! 文字槽位（[`TextBox`]）的宽度 = 构建期用真实字形 advance 量出的**最坏
//! 情况宽度**。运行时右对齐/居中只需按实际文字宽度在槽内平移，绝不会越过
//! 邻居——因为最坏情况已经通过 [`validate`] 断言过互不重叠。
//!
//! 本模块同时被 `build.rs`（`#[path] mod design;`）和 crate 编译，因此
//! 不能引用 `crate::` 里的任何东西，只依赖 std。

use std::collections::HashMap;

/// 预生成的缩放档位（与 Windows 100% / 125% / 150% 对应）。
pub const SCALES: [f32; 3] = [1.0, 1.25, 1.5];

/// 卡片逻辑尺寸（必须与 `skins::SKINS` 注册表一致，有测试锁死）。
pub const CARD_SIZES: [(&str, f32, f32); 4] = [
    ("fragment", 220.0, 212.0),
    ("sleep", 360.0, 280.0),
    ("weather", 320.0, 372.0),
    ("stock", 250.0, 165.0),
];

// ================================================================ 运行时类型

/// 文字对齐方式（槽位宽度是最坏文案宽度）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// 一个文字槽位：`x/y` 是左上角，`w` 是最坏情况宽度（用于校验与右/居中对齐）。
#[derive(Clone, Copy, Debug)]
pub struct TextBox {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub size: f32,
    pub bold: bool,
    pub align: Align,
}

/// 一个静态矩形（分隔线、条形容器、图表槽位等）。
#[derive(Clone, Copy, Debug)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// 一张卡片某一档位的完整静态布局。运行时不修改、不重算。
/// （`build.rs` 单独编译本文件时不会构造它，故允许 dead_code。）
#[allow(dead_code)]
#[derive(Clone, Copy, Debug)]
pub struct Card {
    pub w: f32,
    pub h: f32,
    pub texts: &'static [TextBox],
    pub rects: &'static [Rect],
    /// 通用锚点：今日碎片是 56 个格子左上角；天气是 8 个柱槽中心；
    /// 睡眠是 3 行行首。
    pub points: &'static [(f32, f32)],
    /// 网格格子边长（仅今日碎片使用；0 = 不是网格卡片）。
    pub cell_size: f32,
}

// ================================================================ 度量

/// 构建期文字度量。`build.rs` 用真实字形图集实现；测试也复用同一实现。
pub trait Metrics {
    /// 单个字符在给定字号/字重下的 advance（96dpi 逻辑像素）。
    fn advance(&self, ch: char, size: f32, bold: bool, scale: f32) -> f32;

    /// 行高（逻辑像素）。图集里没有 ascent/descent，按 1.35em 取整。
    fn line_height(&self, size: f32, _bold: bool) -> f32 {
        size * 1.35
    }
}

/// 从 `assets/glyph_atlas.bin` 解析出的度量表（构建期工具用）。
pub struct AtlasMetrics {
    fonts: Vec<AtlasFontMetric>,
}

struct AtlasFontMetric {
    size: f32,
    /// 字形栅格化时的物理缩放（v2 恒为 1.0；多档位图集为 1.25/1.5）。
    raster_scale: f32,
    bold: bool,
    /// 物理像素 advance。
    advances: HashMap<char, f32>,
}

impl AtlasMetrics {
    fn font(&self, size: f32, bold: bool, scale: f32) -> Option<&AtlasFontMetric> {
        self.fonts.iter().filter(|f| f.bold == bold).min_by(|a, b| {
            let key = |f: &AtlasFontMetric| {
                (f.raster_scale - scale).abs() * 1000.0 + (f.size - size).abs()
            };
            key(a)
                .partial_cmp(&key(b))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
    }
}

impl Metrics for AtlasMetrics {
    fn advance(&self, ch: char, size: f32, bold: bool, scale: f32) -> f32 {
        let Some(font) = self.font(size, bold, scale) else {
            return size * 0.5;
        };
        match font.advances.get(&ch) {
            Some(px) => px / font.raster_scale,
            None => size * 0.5,
        }
    }
}

/// 解析字形图集（VHG1 v2/v3）得到文字度量。格式见 `src/bin/gen_glyph_atlas.rs`。
pub fn parse_atlas(data: &[u8]) -> Option<AtlasMetrics> {
    let mut pos = 0usize;
    let mut take = |n: usize| -> Option<&[u8]> {
        let end = pos.checked_add(n)?;
        let s = data.get(pos..end)?;
        pos = end;
        Some(s)
    };
    let u32_at = |s: &[u8]| u32::from_le_bytes(s.try_into().ok().unwrap());
    let f32_at = |s: &[u8]| f32::from_le_bytes(s.try_into().ok().unwrap());

    if take(4)? != b"VHG1" {
        return None;
    }
    let version = u32_at(take(4)?);
    if version != 2 && version != 3 {
        return None;
    }
    let count = u32_at(take(4)?) as usize;
    let mut fonts = Vec::with_capacity(count);
    for _ in 0..count {
        let size = f32_at(take(4)?);
        let raster_scale = if version >= 3 { f32_at(take(4)?) } else { 1.0 };
        let bold = u32_at(take(4)?) != 0;
        let _baseline = f32_at(take(4)?);
        let n = u32_at(take(4)?) as usize;
        let atlas_w = u32_at(take(4)?) as usize;
        let atlas_h = u32_at(take(4)?) as usize;
        let mut advances = HashMap::with_capacity(n);
        for _ in 0..n {
            let ch = char::from_u32(u32_at(take(4)?)).unwrap_or('\u{FFFD}');
            let advance = f32_at(take(4)?);
            // x/y/w/h/bx/by
            take(2 + 2 + 2 + 2 + 4 + 4)?;
            advances.insert(ch, advance);
        }
        take(atlas_w.checked_mul(atlas_h)?)?;
        fonts.push(AtlasFontMetric {
            size,
            raster_scale,
            bold,
            advances,
        });
    }
    Some(AtlasMetrics { fonts })
}

// ================================================================ 槽位序号（皮肤与设计稿的唯一契约）

#[allow(dead_code)] // build.rs 的编译单元只用到部分序号
pub mod slots {
    pub mod fragment {
        pub const TITLE: usize = 0;
        pub const UPDATED: usize = 1;
        pub const DAYS: usize = 2;
        pub const FOOT: usize = 3;
        pub const N: usize = 4;
    }

    pub mod sleep {
        pub const TITLE: usize = 0;
        pub const RANGE: usize = 1;
        pub const TOTAL: usize = 2;
        pub const DATE: usize = 3;
        pub const DEEP: usize = 4;
        pub const LIGHT: usize = 5;
        pub const REM: usize = 6;
        pub const RECENT: usize = 7;
        /// 近 3 晚每行 3 个槽位：日期 / 时长 / 时段。
        pub const ROW0: usize = 8;
        pub const N: usize = 17;
    }

    pub mod weather {
        pub const ICON: usize = 0;
        pub const TEMP: usize = 1;
        pub const FEELS: usize = 2;
        pub const PHRASE: usize = 3;
        pub const H_DATE: usize = 4;
        pub const H_WEATHER: usize = 5;
        pub const H_HILO: usize = 6;
        pub const H_POP: usize = 7;
        /// 三日预报：每行 5 个槽位（日期/图标/短语/温度/概率）。
        pub const ROW0: usize = 8;
        /// 信息格：湿度/雨量/风向/日出/日落/UV 共 6 对。
        pub const INFO0: usize = 23;
        pub const CHART_TITLE: usize = 35;
        pub const PEAK: usize = 36;
        /// 降水图 8 槽的概率标签。
        pub const SLOT_PROB0: usize = 37;
        /// 降水图 8 槽的时间标签。
        pub const SLOT_TIME0: usize = 45;
        pub const FOOTER: usize = 53;
        pub const N: usize = 54;
    }

    pub mod stock {
        pub const HEADER: usize = 0;
        pub const STATUS: usize = 1;
        pub const PRICE: usize = 2;
        pub const CHANGE: usize = 3;
        pub const OHLC: usize = 4;
        pub const MODE: usize = 5;
        pub const AGE: usize = 6;
        pub const N: usize = 7;
    }
}

#[allow(dead_code)] // build.rs 的编译单元只用到部分序号
pub mod rects {
    pub mod weather {
        pub const CHART: usize = 0;
        pub const SEP1: usize = 1;
        pub const SEP2: usize = 2;
        pub const SEP3: usize = 3;
        /// 3 条概率量条轨道。
        pub const GAUGE0: usize = 4;
        /// 8 个降水柱槽（x/宽固定，高度运行时按数据算）。
        pub const BAR0: usize = 7;
        pub const N: usize = 15;
    }

    pub mod sleep {
        pub const STAGE_BAR: usize = 0;
        /// 近 3 晚的时长条轨道。
        pub const ROW_BAR0: usize = 1;
        pub const N: usize = 4;
    }

    pub mod stock {
        pub const CHART: usize = 0;
        pub const N: usize = 1;
    }
}

// ================================================================ 构建期结果

/// 构建期求出的卡片布局（Vec，便于 build.rs 生成静态表）。
pub struct BuiltCard {
    pub id: &'static str,
    pub w: f32,
    pub h: f32,
    pub texts: Vec<TextBox>,
    pub rects: Vec<Rect>,
    pub points: Vec<(f32, f32)>,
    pub cell_size: f32,
    pub keepouts: Vec<Rect>,
}

// ================================================================ 求解器

struct Builder<'a> {
    scale: f32,
    m: &'a dyn Metrics,
    id: &'static str,
    w: f32,
    h: f32,
    texts: Vec<TextBox>,
    rects: Vec<Rect>,
    points: Vec<(f32, f32)>,
    cell_size: f32,
    keepouts: Vec<Rect>,
}

impl<'a> Builder<'a> {
    fn new(id: &'static str, w: f32, h: f32, scale: f32, m: &'a dyn Metrics) -> Self {
        Builder {
            scale,
            m,
            id,
            w,
            h,
            texts: Vec::new(),
            rects: Vec::new(),
            points: Vec::new(),
            cell_size: 0.0,
            keepouts: Vec::new(),
        }
    }

    /// 吸附到该档位的设备像素网格（125% 下 15 → 15.2 逻辑 = 19 物理 px）。
    fn px(&self, v: f32) -> f32 {
        (v * self.scale).round() / self.scale
    }

    fn width(&self, s: &str, size: f32, bold: bool) -> f32 {
        s.chars()
            .map(|ch| self.m.advance(ch, size, bold, self.scale))
            .sum()
    }

    /// 加一个文字槽位。`anchor` 语义随 `align`：左对齐=左边界，居中=中心，
    /// 右对齐=右边界。槽宽取最坏文案宽度 + 0.5px 安全边。
    fn text(
        &mut self,
        anchor: f32,
        y: f32,
        align: Align,
        _label: &str,
        size: f32,
        bold: bool,
        sample: &str,
    ) -> usize {
        let w = self.width(sample, size, bold) + 0.5;
        let raw_x = match align {
            Align::Left => anchor,
            Align::Center => anchor - w / 2.0,
            Align::Right => anchor - w,
        };
        let x = self.px(raw_x);
        let y = self.px(y);
        let h = self.m.line_height(size, bold);
        self.texts.push(TextBox {
            x,
            y,
            w,
            h,
            size,
            bold,
            align,
        });
        // 展示用的 `_label` 只是给调用点读的；真正度量的是 sample。
        debug_assert!(!_label.is_empty() || sample.is_empty());
        self.texts.len() - 1
    }

    /// 静态矩形：四条边都吸附到设备像素。
    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32) -> usize {
        let x0 = self.px(x);
        let y0 = self.px(y);
        let x1 = self.px(x + w);
        let y1 = self.px(y + h);
        self.rects.push(Rect {
            x: x0,
            y: y0,
            w: (x1 - x0).max(1.0 / self.scale),
            h: (y1 - y0).max(1.0 / self.scale),
        });
        self.rects.len() - 1
    }

    fn finish(self, text_count: usize) -> BuiltCard {
        assert_eq!(
            self.texts.len(),
            text_count,
            "{}: text slot count drifted from design",
            self.id
        );
        BuiltCard {
            id: self.id,
            w: self.w,
            h: self.h,
            texts: self.texts,
            rects: self.rects,
            points: self.points,
            cell_size: self.cell_size,
            keepouts: self.keepouts,
        }
    }
}

/// 求某一缩放档位的全部卡片布局（顺序与 `CARD_SIZES` / `SKINS` 一致）。
pub fn cards(scale: f32, m: &dyn Metrics) -> Vec<BuiltCard> {
    vec![
        fragment(scale, m),
        sleep(scale, m),
        weather(scale, m),
        stock(scale, m),
    ]
}

// ---------------------------------------------------------------- 今日碎片

fn fragment(scale: f32, m: &dyn Metrics) -> BuiltCard {
    let (w, h) = (CARD_SIZES[0].1, CARD_SIZES[0].2);
    let mut b = Builder::new("fragment", w, h, scale, m);

    b.text(14.0, 7.0, Align::Left, "今日碎片", 11.0, true, "今日碎片");
    b.text(206.0, 9.0, Align::Right, "23:59", 8.0, false, "23:59");
    b.text(14.0, 27.0, Align::Left, "888 天", 8.0, false, "8888 天");
    b.text(
        14.0,
        176.0,
        Align::Left,
        "23:59起 23:59睡",
        9.0,
        false,
        "23:59起 23:59睡",
    );

    // 8 周 × 7 天热力网格：15px 格子 + 1px 间距，整体居中。
    let cell = b.px(15.0);
    let step = b.px(16.0);
    let grid_w = 7.0 * step + cell;
    let grid_h = 6.0 * step + cell;
    let x0 = b.px((w - grid_w) / 2.0);
    let y0 = b.px(52.0);
    for col in 0..8 {
        for row in 0..7 {
            b.points
                .push((x0 + col as f32 * step, y0 + row as f32 * step));
        }
    }
    b.cell_size = cell;
    b.keepouts.push(Rect {
        x: x0,
        y: y0,
        w: grid_w,
        h: grid_h,
    });

    b.finish(slots::fragment::N)
}

// ---------------------------------------------------------------- 昨晚睡眠

fn sleep(scale: f32, m: &dyn Metrics) -> BuiltCard {
    let (w, h) = (CARD_SIZES[1].1, CARD_SIZES[1].2);
    let mut b = Builder::new("sleep", w, h, scale, m);

    b.text(18.0, 11.0, Align::Left, "昨晚睡眠", 12.0, true, "昨晚睡眠");
    b.text(
        342.0,
        14.0,
        Align::Right,
        "23:59 → 23:59",
        9.0,
        false,
        "23:59 → 23:59",
    );
    b.text(18.0, 34.0, Align::Left, "23h59分", 30.0, true, "23h59分");
    b.text(
        342.0,
        88.0,
        Align::Right,
        "2026-12-08",
        9.0,
        false,
        "2026-12-08",
    );
    b.text(18.0, 140.0, Align::Left, "23h59分", 10.0, true, "23h59分");
    b.text(124.0, 140.0, Align::Left, "23h59分", 10.0, true, "23h59分");
    b.text(230.0, 140.0, Align::Left, "23h59分", 10.0, true, "23h59分");
    b.text(18.0, 168.0, Align::Left, "近 3 晚", 9.0, false, "近 3 晚");

    let rows = [192.0f32, 216.0, 240.0];
    for y in rows {
        b.text(18.0, y, Align::Left, "12-08", 9.0, false, "12-08");
        b.text(166.0, y, Align::Left, "23h59分", 10.0, true, "23h59分");
        b.text(
            342.0,
            y,
            Align::Right,
            "23:59 → 23:59",
            8.0,
            false,
            "23:59 → 23:59",
        );
        b.points.push((18.0, y));
    }

    b.rect(18.0, 120.0, 300.0, 10.0);
    for y in rows {
        b.rect(62.0, y + 6.0, 96.0, 7.0);
    }

    b.finish(slots::sleep::N)
}

// ---------------------------------------------------------------- 天气

fn weather(scale: f32, m: &dyn Metrics) -> BuiltCard {
    let (w, h) = (CARD_SIZES[2].1, CARD_SIZES[2].2);
    let mut b = Builder::new("weather", w, h, scale, m);

    const RIGHT: f32 = 304.0;
    let fc_rows = [116.0f32, 142.0, 168.0];
    let gauge_rows = [131.0f32, 157.0, 183.0];
    let info_rows = [200.0f32, 217.0, 234.0];
    let slot_cx = [34.0f32, 70.0, 106.0, 142.0, 178.0, 214.0, 250.0, 286.0];

    // ---- 顶部 ----
    b.text(20.0, 8.0, Align::Left, "☀", 34.0, false, "☀");
    b.text(304.0, 4.0, Align::Right, "-40.0°C", 28.0, true, "-40.0°C");
    b.text(
        RIGHT,
        44.0,
        Align::Right,
        "体感 -40.0°",
        10.0,
        false,
        "体感 -40.0°",
    );
    b.text(
        160.0,
        60.0,
        Align::Center,
        "强雷暴伴冰雹",
        18.0,
        true,
        "强雷暴伴冰雹",
    );

    // ---- 三日预报 ----
    b.text(16.0, 98.0, Align::Left, "日期", 9.0, false, "日期");
    b.text(94.0, 98.0, Align::Left, "天气", 9.0, false, "天气");
    b.text(262.0, 98.0, Align::Right, "高 / 低", 9.0, false, "高 / 低");
    b.text(RIGHT, 98.0, Align::Right, "概率", 9.0, false, "概率");
    for &y in &fc_rows {
        b.text(16.0, y, Align::Left, "12/08", 10.0, false, "12/08");
        b.text(64.0, y - 2.0, Align::Left, "☀", 15.0, false, "☀");
        b.text(
            94.0,
            y,
            Align::Left,
            "强雷暴伴冰雹",
            10.0,
            false,
            "强雷暴伴冰雹",
        );
        b.text(
            184.0,
            y + 1.0,
            Align::Left,
            "99.9/99.9",
            9.0,
            false,
            "99.9/99.9",
        );
        b.text(RIGHT, y, Align::Right, "100%", 10.0, false, "100%");
    }

    // ---- 信息格：湿度/雨量/风向 | 日出/日落/UV ----
    let left = [
        ("湿度", "100%", "湿度", "100%"),
        ("雨量", "999.9 mm", "雨量", "999.9 mm"),
        ("风向", "西北风 999.9 km/h", "风向", "西北风 999.9 km/h"),
    ];
    for (i, (label, value, ls, vs)) in left.iter().enumerate() {
        let y = info_rows[i];
        b.text(43.0, y, Align::Right, label, 10.0, false, ls);
        b.text(47.0, y, Align::Left, value, 10.0, false, vs);
    }
    let right = [("日出", "23:59"), ("日落", "23:59"), ("UV", "99.9")];
    for (i, (label, value)) in right.iter().enumerate() {
        let y = info_rows[i];
        b.text(179.0, y, Align::Right, label, 10.0, false, label);
        b.text(183.0, y, Align::Left, value, 10.0, false, value);
    }

    // ---- 未来 2 小时降水 ----
    b.text(
        16.0,
        262.0,
        Align::Left,
        "未来 2 小时降水",
        10.0,
        true,
        "未来 2 小时降水",
    );
    b.text(
        RIGHT,
        263.0,
        Align::Right,
        "峰值 999.9 mm",
        9.0,
        false,
        "峰值 999.9 mm",
    );
    for &cx in &slot_cx {
        b.text(cx, 280.0, Align::Center, "100%", 8.0, false, "100%");
        b.text(cx, 334.0, Align::Center, "23:59", 8.0, false, "23:59");
        b.points.push((cx, 330.0));
    }
    b.text(
        160.0,
        352.0,
        Align::Center,
        "广州 · 黄埔区 · 开源大道东 · 23:59 更新",
        9.0,
        false,
        "广州 · 黄埔区 · 开源大道东 · 23:59 更新",
    );

    // ---- 固定矩形 ----
    b.rect(16.0, 294.0, 288.0, 36.0); // CHART（y+h = 基线 330）
    b.rect(16.0, 92.0, 288.0, 1.0); // SEP1
    b.rect(16.0, 192.0, 288.0, 1.0); // SEP2
    b.rect(16.0, 254.0, 288.0, 1.0); // SEP3
    for &gy in &gauge_rows {
        b.rect(272.0, gy, 32.0, 3.0);
    }
    for &cx in &slot_cx {
        b.rect(cx - 9.0, 294.0, 18.0, 36.0);
    }

    b.finish(slots::weather::N)
}

// ---------------------------------------------------------------- 行情

fn stock(scale: f32, m: &dyn Metrics) -> BuiltCard {
    let (w, h) = (CARD_SIZES[3].1, CARD_SIZES[3].2);
    let mut b = Builder::new("stock", w, h, scale, m);

    b.text(
        14.0,
        9.0,
        Align::Left,
        "贵州茅台  600519",
        11.0,
        true,
        "贵州茅台  600519",
    );
    b.text(236.0, 10.0, Align::Right, "已收盘", 9.0, false, "已收盘");
    b.text(
        14.0,
        28.0,
        Align::Left,
        "HK$ 9999.99",
        24.0,
        true,
        "HK$ 9999.99",
    );
    b.text(
        14.0,
        64.0,
        Align::Left,
        "+99.99   +99.99%",
        11.0,
        true,
        "+99.99   +99.99%",
    );
    b.text(
        14.0,
        130.0,
        Align::Left,
        "开 9999.99   高 9999.99   低 9999.99",
        9.0,
        false,
        "开 9999.99   高 9999.99   低 9999.99",
    );
    b.text(14.0, 146.0, Align::Left, "日K 120", 9.0, false, "日K 120");
    b.text(
        236.0,
        146.0,
        Align::Right,
        "99分钟前刷新",
        9.0,
        false,
        "99分钟前刷新",
    );

    b.rect(12.0, 82.0, 226.0, 44.0);

    b.finish(slots::stock::N)
}

// ================================================================ 构建期校验

/// 校验一张卡：越界、文字槽位互相重叠、文字侵入 keepout、网格越界/重叠。
/// 返回全部问题描述；空 = 通过（build.rs 在非空时让构建失败）。
pub fn validate(c: &BuiltCard) -> Vec<String> {
    let mut errs = Vec::new();
    let eps = 0.05;

    for (i, t) in c.texts.iter().enumerate() {
        if t.x < -eps || t.y < -eps || t.x + t.w > c.w + eps || t.y + t.h > c.h + eps {
            errs.push(format!(
                "{}: text#{i} out of card: x={:.2} y={:.2} w={:.2} h={:.2} (card {}x{})",
                c.id, t.x, t.y, t.w, t.h, c.w, c.h
            ));
        }
        for (k, keep) in c.keepouts.iter().enumerate() {
            if overlaps((t.x, t.y, t.w, t.h), (keep.x, keep.y, keep.w, keep.h)) {
                errs.push(format!(
                    "{}: text#{i} overlaps keepout#{k} at ({:.1},{:.1})",
                    c.id, t.x, t.y
                ));
            }
        }
    }
    for i in 0..c.texts.len() {
        for j in (i + 1)..c.texts.len() {
            let a = &c.texts[i];
            let b = &c.texts[j];
            if overlaps((a.x, a.y, a.w, a.h), (b.x, b.y, b.w, b.h)) {
                errs.push(format!(
                    "{}: text#{i} ({:.1},{:.1} {:.1}x{:.1}) overlaps text#{j} ({:.1},{:.1} {:.1}x{:.1})",
                    c.id, a.x, a.y, a.w, a.h, b.x, b.y, b.w, b.h
                ));
            }
        }
    }
    for (k, r) in c.rects.iter().enumerate() {
        if r.x < -eps || r.y < -eps || r.x + r.w > c.w + eps || r.y + r.h > c.h + eps {
            errs.push(format!(
                "{}: rect#{k} out of card: ({:.1},{:.1} {:.1}x{:.1})",
                c.id, r.x, r.y, r.w, r.h
            ));
        }
    }
    if c.cell_size > 0.0 {
        for (i, &(x, y)) in c.points.iter().enumerate() {
            if x < -eps || y < -eps || x + c.cell_size > c.w + eps || y + c.cell_size > c.h + eps {
                errs.push(format!(
                    "{}: cell#{i} out of card at ({:.1},{:.1}) size {:.1}",
                    c.id, x, y, c.cell_size
                ));
            }
        }
        for i in 0..c.points.len() {
            for j in (i + 1)..c.points.len() {
                let (ax, ay) = c.points[i];
                let (bx, by) = c.points[j];
                if overlaps(
                    (ax, ay, c.cell_size, c.cell_size),
                    (bx, by, c.cell_size, c.cell_size),
                ) {
                    errs.push(format!("{}: cell#{i} overlaps cell#{j}", c.id));
                }
            }
        }
    }
    errs
}

fn overlaps(a: (f32, f32, f32, f32), b: (f32, f32, f32, f32)) -> bool {
    a.0 < b.0 + b.2 - 0.01
        && b.0 < a.0 + a.2 - 0.01
        && a.1 < b.1 + b.3 - 0.01
        && b.1 < a.1 + a.3 - 0.01
}

// ================================================================ 测试

#[cfg(test)]
mod tests {
    use super::*;

    fn metrics() -> AtlasMetrics {
        parse_atlas(include_bytes!("../assets/glyph_atlas.bin")).expect("atlas parses")
    }

    #[test]
    fn every_card_validates_at_every_scale() {
        let m = metrics();
        for &scale in &SCALES {
            for card in cards(scale, &m) {
                let errs = validate(&card);
                assert!(errs.is_empty(), "{errs:#?}");
            }
        }
    }

    #[test]
    fn fragment_grid_is_compact_and_clear_of_footer() {
        let m = metrics();
        for &scale in &SCALES {
            let card = fragment(scale, &m);
            assert_eq!(card.points.len(), 56);
            assert!(
                card.cell_size <= 15.0 + 0.5 / scale,
                "cell too big: {}",
                card.cell_size
            );
            // 页脚文字槽位在网格下方，不重叠（validate 也覆盖，这里显式锁死）
            let foot = &card.texts[slots::fragment::FOOT];
            let grid = card.keepouts[0];
            assert!(foot.y >= grid.y + grid.h, "footer overlaps grid");
        }
    }

    #[test]
    fn weather_right_aligned_slots_end_on_anchor() {
        let m = metrics();
        for &scale in &SCALES {
            let card = weather(scale, &m);
            for &idx in &[
                slots::weather::TEMP,
                slots::weather::FEELS,
                slots::weather::H_POP,
            ] {
                let t = &card.texts[idx];
                assert_eq!(t.align, Align::Right);
                assert!(
                    (t.x + t.w - 304.0).abs() <= 1.0 / scale + 0.5,
                    "right edge drift: {}",
                    t.x + t.w
                );
            }
        }
    }

    #[test]
    fn atlas_parser_reads_v2_advances() {
        let m = metrics();
        let w = m.advance('1', 9.0, false, 1.0);
        assert!(w > 1.0 && w < 20.0);
        // 同一字号下不同字符宽度应有差异（不是常量估算）
        assert_ne!(
            m.advance('1', 9.0, false, 1.0),
            m.advance('今', 9.0, false, 1.0)
        );
    }
}
