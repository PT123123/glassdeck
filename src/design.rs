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
pub const CARD_SIZES: [(&str, f32, f32); 5] = [
    ("fragment", 220.0, 212.0),
    ("sleep", 360.0, 280.0),
    ("weather", 320.0, 372.0),
    ("stock", 250.0, 165.0),
    ("lyrics", 560.0, 150.0),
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
    /// >0 时运行时按字符数截断（构建期按「最宽字符 = 1em」算出的安全上限）。
    /// 0 = 不截断。动态列表的定宽列用它，保证长进程名/歌名不会越界。
    pub max_chars: u16,
}

/// 动态列表：行 0 的文字/矩形槽位直接复用 `Card.texts/rects` 里的连续区间，
/// 运行时第 i 行 = 槽位 y + i×pitch。行数由数据决定（≤ capacity），
/// 不做测量、不重新布局、不分配。
#[derive(Clone, Copy, Debug)]
pub struct ListSpec {
    pub first_text: u16,
    pub text_count: u16,
    pub first_rect: u16,
    pub rect_count: u16,
    pub pitch: f32,
    pub capacity: u16,
    pub clip: Rect,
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
    /// 动态列表（进程表、歌词候选、菜单项……）。
    pub lists: &'static [ListSpec],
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
        /// 近 3 晚的行模板：日期 / 时长 / 时段（1 行 × 3 槽）。
        pub const ROW0: usize = 8;
        pub const N: usize = 11;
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
        /// 三日预报：只存 1 行模板（日期/图标/短语/温度/概率），
        /// 运行时按列表行号重复。
        pub const ROW0: usize = 8;
        /// 信息格：湿度/雨量/风向/日出/日落/UV 共 6 对。
        pub const INFO0: usize = 13;
        pub const CHART_TITLE: usize = 25;
        pub const PEAK: usize = 26;
        /// 降水图 8 槽的概率标签。
        pub const SLOT_PROB0: usize = 27;
        /// 降水图 8 槽的时间标签。
        pub const SLOT_TIME0: usize = 35;
        pub const FOOTER: usize = 43;
        pub const N: usize = 44;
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

    pub mod lyrics {
        pub const TITLE: usize = 0;
        pub const ARTIST: usize = 1;
        pub const TIME: usize = 2;
        /// 当前行 / 下一行 / 再下一行。
        pub const LINE1: usize = 3;
        pub const LINE2: usize = 4;
        pub const LINE3: usize = 5;
        pub const N: usize = 6;
    }
}

#[allow(dead_code)] // build.rs 的编译单元只用到部分序号
pub mod rects {
    pub mod weather {
        pub const CHART: usize = 0;
        pub const SEP1: usize = 1;
        pub const SEP2: usize = 2;
        pub const SEP3: usize = 3;
        /// 预报行的概率量条轨道（行模板，只有 1 条）。
        pub const GAUGE0: usize = 4;
        /// 8 个降水柱槽（x/宽固定，高度运行时按数据算）。
        pub const BAR0: usize = 5;
        pub const N: usize = 13;
    }

    pub mod sleep {
        pub const STAGE_BAR: usize = 0;
        /// 近 3 晚的时长条轨道（行模板，只有 1 条）。
        pub const ROW_BAR0: usize = 1;
        pub const N: usize = 2;
    }

    pub mod stock {
        pub const CHART: usize = 0;
        pub const N: usize = 1;
    }

    pub mod lyrics {
        pub const COVER: usize = 0;
        pub const PROGRESS: usize = 1;
        pub const N: usize = 2;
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
    pub lists: Vec<BuiltList>,
}

pub struct BuiltList {
    pub first_text: u16,
    pub text_count: u16,
    pub first_rect: u16,
    pub rect_count: u16,
    pub pitch: f32,
    pub capacity: u16,
    pub clip: Rect,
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
    lists: Vec<BuiltList>,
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
            lists: Vec::new(),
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
            max_chars: 0,
        });
        // 展示用的 `_label` 只是给调用点读的；真正度量的是 sample。
        debug_assert!(!_label.is_empty() || sample.is_empty());
        self.texts.len() - 1
    }

    /// 定宽文字槽（动态列表列）：`x` 是列左边界，`w` 是列宽；
    /// `clip=true` 时按「最宽字符 = 1em」算出安全字符上限，运行时截断。
    /// 这样进程名/歌名再长也不会侵入下一列，且不需要运行时测宽。
    #[allow(clippy::too_many_arguments)]
    fn text_fixed(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        align: Align,
        size: f32,
        bold: bool,
        sample: &str,
        clip: bool,
    ) -> usize {
        let x0 = self.px(x);
        let x1 = self.px(x + w);
        let w = (x1 - x0).max(1.0);
        let y = self.px(y);
        let h = self.m.line_height(size, bold);
        let max_chars = if clip {
            (w / size).floor().max(1.0) as u16
        } else {
            0
        };
        let _ = sample;
        self.texts.push(TextBox {
            x: x0,
            y,
            w,
            h,
            size,
            bold,
            align,
            max_chars,
        });
        self.texts.len() - 1
    }

    /// 注册一个动态列表。`first_text/text_count`、`first_rect/rect_count`
    /// 必须指向本卡里已经加好的连续槽位（行 0 的模板）。
    #[allow(clippy::too_many_arguments)]
    fn list(
        &mut self,
        first_text: usize,
        text_count: usize,
        first_rect: usize,
        rect_count: usize,
        pitch: f32,
        capacity: usize,
        clip: Rect,
    ) -> usize {
        let clip = Rect {
            x: self.px(clip.x),
            y: self.px(clip.y),
            w: self.px(clip.x + clip.w) - self.px(clip.x),
            h: self.px(clip.y + clip.h) - self.px(clip.y),
        };
        self.lists.push(BuiltList {
            first_text: first_text as u16,
            text_count: text_count as u16,
            first_rect: first_rect as u16,
            rect_count: rect_count as u16,
            pitch: self.px(pitch),
            capacity: capacity as u16,
            clip,
        });
        self.lists.len() - 1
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
            lists: self.lists,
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
        lyrics(scale, m),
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

    // 近 3 晚：只放 1 行模板，运行时按列表行号重复。
    let row_y = 192.0;
    b.text(18.0, row_y, Align::Left, "12-08", 9.0, false, "12-08");
    b.text(166.0, row_y, Align::Left, "23h59分", 10.0, true, "23h59分");
    b.text(
        342.0,
        row_y,
        Align::Right,
        "23:59 → 23:59",
        8.0,
        false,
        "23:59 → 23:59",
    );

    b.rect(18.0, 120.0, 300.0, 10.0);
    b.rect(62.0, row_y + 6.0, 96.0, 7.0);
    b.list(
        slots::sleep::ROW0,
        3,
        rects::sleep::ROW_BAR0,
        1,
        24.0,
        3,
        Rect {
            x: 0.0,
            y: 186.0,
            w: 360.0,
            h: 72.0,
        },
    );

    b.finish(slots::sleep::N)
}

// ---------------------------------------------------------------- 天气

fn weather(scale: f32, m: &dyn Metrics) -> BuiltCard {
    let (w, h) = (CARD_SIZES[2].1, CARD_SIZES[2].2);
    let mut b = Builder::new("weather", w, h, scale, m);

    const RIGHT: f32 = 304.0;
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
    // 三日预报：只放 1 行模板（5 个文字 + 1 条量条轨道）。
    let y = 116.0;
    b.text(16.0, y, Align::Left, "12/08", 10.0, false, "12/08");
    b.text(64.0, y - 2.0, Align::Left, "☀", 14.0, false, "☀");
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
    b.list(
        slots::weather::ROW0,
        5,
        rects::weather::GAUGE0,
        1,
        26.0,
        3,
        Rect {
            x: 0.0,
            y: 112.0,
            w: 320.0,
            h: 84.0,
        },
    );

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
    b.rect(272.0, 131.0, 32.0, 3.0);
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

// ---------------------------------------------------------------- 未来插件：系统监控（任务管理器式动态表）

/// SystemDash 的 GlassDeck 版布局蓝图（0..1.0 设计稿）。
///
/// 900×1140：顶部工具栏 + 4 张 430×120 折线卡 + 24 行动态进程表。
/// 进程表只声明 **1 行模板**（6 列），`capacity=24`、`pitch=18`；
/// 运行时按排名取前 N 行、行号×18 平移即可。列宽固定 + `max_chars`
/// 截断，进程名再长也不会串列。
pub fn sysdash_plan(scale: f32, m: &dyn Metrics) -> BuiltCard {
    let (w, h) = (900.0, 1140.0);
    let mut b = Builder::new("sysdash", w, h, scale, m);

    // ---- 顶部工具栏 ----
    b.text_fixed(
        14.0,
        8.0,
        300.0,
        Align::Left,
        12.0,
        true,
        "● 系统监控",
        false,
    );
    for (i, label) in [
        "1s",
        "2s",
        "5s",
        "排序·CPU",
        "窗口",
        "15s",
        "30s",
        "60s",
        "刷新",
    ]
    .iter()
    .enumerate()
    {
        b.text_fixed(
            350.0 + i as f32 * 52.0,
            8.0,
            46.0,
            Align::Center,
            9.0,
            false,
            label,
            false,
        );
    }
    b.text_fixed(
        640.0,
        34.0,
        246.0,
        Align::Right,
        9.0,
        false,
        "每 2s 刷新 · 24 个进程 · CPU 排序",
        false,
    );
    b.text_fixed(14.0, 68.0, 200.0, Align::Left, 12.0, true, "进程", false);

    // ---- 4 张折线卡 ----
    let cards = [
        (14.0f32, 96.0f32, "处理器", "100%"),
        (456.0, 96.0, "内存", "100%"),
        (14.0, 224.0, "磁盘", "999 MB/s"),
        (456.0, 224.0, "网络", "999 Mb/s"),
    ];
    for &(x, y, label, _value) in &cards {
        b.rect(x, y, 430.0, 120.0);
        b.rect(x + 10.0, y + 26.0, 410.0, 84.0);
        for gy in [47.0f32, 68.0, 89.0] {
            b.rect(x + 10.0, y + gy, 410.0, 1.0);
        }
        b.text_fixed(
            x + 10.0,
            y + 6.0,
            200.0,
            Align::Left,
            10.0,
            true,
            label,
            false,
        );
        b.text_fixed(
            x + 210.0,
            y + 6.0,
            210.0,
            Align::Right,
            10.0,
            false,
            "99.9%",
            false,
        );
        b.text_fixed(
            x + 13.0,
            y + 28.0,
            60.0,
            Align::Left,
            8.0,
            false,
            "100%",
            false,
        );
        b.text_fixed(
            x + 13.0,
            y + 95.0,
            90.0,
            Align::Left,
            8.0,
            false,
            "-30s",
            false,
        );
        b.text_fixed(
            x + 330.0,
            y + 95.0,
            90.0,
            Align::Right,
            8.0,
            false,
            "现在",
            false,
        );
    }

    // ---- 进程表 ----
    let heads = [
        (14.0f32, 250.0, "名称"),
        (274.0, 90.0, "CPU"),
        (374.0, 90.0, "内存"),
        (474.0, 90.0, "GPU"),
        (584.0, 100.0, "IO"),
        (694.0, 192.0, "说明"),
    ];
    for &(x, cw, label) in &heads {
        b.text_fixed(x, 590.0, cw, Align::Left, 8.0, false, label, false);
    }

    // 行模板（只有第 0 行；其余运行时按 pitch 平移）
    let row_text = b.texts.len();
    b.text_fixed(14.0, 612.0, 250.0, Align::Left, 9.0, false, "进程名", true);
    b.text_fixed(274.0, 612.0, 90.0, Align::Left, 9.0, false, "99.9%", true);
    b.text_fixed(374.0, 612.0, 90.0, Align::Left, 9.0, false, "999 MB", true);
    b.text_fixed(474.0, 612.0, 90.0, Align::Left, 9.0, false, "99.9%", true);
    b.text_fixed(
        584.0,
        612.0,
        100.0,
        Align::Left,
        9.0,
        false,
        "999 MB/s",
        true,
    );
    b.text_fixed(694.0, 612.0, 192.0, Align::Left, 9.0, false, "浏览器", true);
    let row_rect = b.rects.len();
    b.rect(14.0, 612.0, 872.0, 18.0);
    b.list(
        row_text,
        6,
        row_rect,
        1,
        18.0,
        24,
        Rect {
            x: 0.0,
            y: 606.0,
            w: 900.0,
            h: 470.0, // 预留 125%/150% 档位 pitch 吸附后的累计增量
        },
    );
    b.text_fixed(
        14.0,
        1086.0,
        500.0,
        Align::Left,
        9.0,
        false,
        "24 个进程 · 按 CPU 使用率排序",
        false,
    );

    b.finish(45)
}

// ---------------------------------------------------------------- 未来插件：桌面歌词

/// MusicLyrics 的布局蓝图：560×150，封面 + 歌名/歌手/时间 + 进度条 + 三行歌词。
/// 歌词是长文本，槽位用定宽 + `max_chars` 截断（运行时零测量）。
fn lyrics(scale: f32, m: &dyn Metrics) -> BuiltCard {
    let (w, h) = (CARD_SIZES[4].1, CARD_SIZES[4].2);
    let mut b = Builder::new("lyrics", w, h, scale, m);

    b.rect(16.0, 13.0, 60.0, 60.0); // 封面
    b.text_fixed(88.0, 13.0, 340.0, Align::Left, 13.0, false, "歌名", true);
    b.text_fixed(88.0, 35.0, 340.0, Align::Left, 10.0, false, "歌手", true);
    b.text_fixed(
        436.0,
        35.0,
        108.0,
        Align::Right,
        9.0,
        false,
        "3:45 / 4:20",
        false,
    );
    b.rect(16.0, 55.0, 528.0, 2.0); // 进度轨道
    b.text_fixed(
        16.0,
        78.0,
        528.0,
        Align::Center,
        15.0,
        true,
        "这一行是当前歌词，最长可能很长很长很长",
        true,
    );
    b.text_fixed(
        16.0,
        100.0,
        528.0,
        Align::Center,
        11.0,
        false,
        "下一行歌词同样可能很长很长很长",
        true,
    );
    b.text_fixed(
        16.0,
        118.0,
        528.0,
        Align::Center,
        10.0,
        false,
        "再下一行歌词",
        true,
    );

    b.finish(6)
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
    for (li, list) in c.lists.iter().enumerate() {
        let ti = list.first_text as usize;
        let tc = list.text_count as usize;
        let ri = list.first_rect as usize;
        let rc = list.rect_count as usize;
        if ti + tc > c.texts.len() || ri + rc > c.rects.len() || list.capacity == 0 {
            errs.push(format!("{}: list#{li} has invalid slot range", c.id));
            continue;
        }
        let clip = list.clip;
        if clip.x < -eps
            || clip.y < -eps
            || clip.x + clip.w > c.w + eps
            || clip.y + clip.h > c.h + eps
        {
            errs.push(format!(
                "{}: list#{li} clip out of card: ({:.1},{:.1} {:.1}x{:.1})",
                c.id, clip.x, clip.y, clip.w, clip.h
            ));
        }
        // 行模板高度不得超过行距
        let top = c.texts[ti..ti + tc]
            .iter()
            .map(|t| t.y)
            .fold(f32::MAX, f32::min);
        let bottom = c.texts[ti..ti + tc]
            .iter()
            .map(|t| t.y + t.h)
            .fold(f32::MIN, f32::max);
        if bottom - top > list.pitch + eps {
            errs.push(format!(
                "{}: list#{li} row template {:.1}px taller than pitch {:.1}px",
                c.id,
                bottom - top,
                list.pitch
            ));
        }
        // 静态文字不得侵入列表的裁剪区
        for (j, t) in c.texts.iter().enumerate() {
            if (ti..ti + tc).contains(&j) {
                continue;
            }
            if overlaps((t.x, t.y, t.w, t.h), (clip.x, clip.y, clip.w, clip.h)) {
                errs.push(format!("{}: text#{j} intrudes list#{li} clip", c.id));
            }
        }
        for i in 0..list.capacity as usize {
            let dy = i as f32 * list.pitch;
            for (k, t) in c.texts[ti..ti + tc].iter().enumerate() {
                let y = t.y + dy;
                if t.x < clip.x - eps
                    || t.x + t.w > clip.x + clip.w + eps
                    || y < clip.y - eps
                    || y + t.h > clip.y + clip.h + eps
                {
                    errs.push(format!(
                        "{}: list#{li} row{i} text{k} outside clip at ({:.1},{:.1})",
                        c.id, t.x, y
                    ));
                }
            }
            for (k, r) in c.rects[ri..ri + rc].iter().enumerate() {
                let y = r.y + dy;
                if r.x < clip.x - eps
                    || r.x + r.w > clip.x + clip.w + eps
                    || y < clip.y - eps
                    || y + r.h > clip.y + clip.h + eps
                {
                    errs.push(format!("{}: list#{li} row{i} rect{k} outside clip", c.id));
                }
            }
            if i > 0 {
                // 行内文字互不重叠（行 0 已由全局校验覆盖）
                for a in 0..tc {
                    for b in (a + 1)..tc {
                        let ta = &c.texts[ti + a];
                        let tb = &c.texts[ti + b];
                        if overlaps((ta.x, ta.y + dy, ta.w, ta.h), (tb.x, tb.y + dy, tb.w, tb.h)) {
                            errs.push(format!(
                                "{}: list#{li} row{i} text#{a} overlaps text#{b}",
                                c.id
                            ));
                        }
                    }
                }
            }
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
    fn future_plugin_plans_validate() {
        let m = metrics();
        for &scale in &SCALES {
            for card in [sysdash_plan(scale, &m), lyrics(scale, &m)] {
                let errs = validate(&card);
                assert!(errs.is_empty(), "{} @{scale}: {errs:#?}", card.id);
            }
            let sys = sysdash_plan(scale, &m);
            assert_eq!(sys.lists.len(), 1);
            assert_eq!(sys.lists[0].capacity, 24);
            assert_eq!(sys.lists[0].text_count, 6);
            // 进程名/说明列必须有截断上限，避免长名字串列
            let row = sys.lists[0].first_text as usize;
            assert!(sys.texts[row].max_chars > 0);
            assert!(sys.texts[row + 5].max_chars > 0);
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
