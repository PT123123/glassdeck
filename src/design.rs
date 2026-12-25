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
//! 新插件写布局优先用 [`Area`] DSL：`hsplit` / `vsplit` / `grid` 切容器，
//! `Builder::text_in` / `rect_in` 落槽位，动态表用 `Builder::repeat` 只声明
//! 一行模板。切分溢出会在 `cargo build` 阶段直接失败。
//!
//! 本模块同时被 `build.rs`（`#[path] mod design;`）和 crate 编译，因此
//! 不能引用 `crate::` 里的任何东西，只依赖 std。

use std::collections::HashMap;

/// 预生成的缩放档位（与 Windows 100% / 125% / 150% 对应）。
pub const SCALES: [f32; 3] = [1.0, 1.25, 1.5];

/// 卡片内容与卡片边缘的最小距离（96dpi 逻辑像素）。
///
/// 这是「内容 ↔ 边缘」的统一边界：[`validate`] 断言全部文字槽/矩形
/// （列表 clip 除外——它只是裁剪区，不是墨迹）都收在
/// `[CARD_PAD, 边长-CARD_PAD]` 里，越线 `cargo build` 直接失败。
/// 文字槽的设计框（1.35em 行高）比真实墨迹更高，因此真实墨迹边距
/// ≥ CARD_PAD，视觉上不会贴边。
pub const CARD_PAD: f32 = 14.0;

/// 卡片逻辑尺寸（必须与 `skins::SKINS` 注册表一致，有测试锁死）。
pub const CARD_SIZES: [(&str, f32, f32); 6] = [
    // 155 = CARD_PAD(14) + 热力网格宽(7×16+15=127) + CARD_PAD(14)：
    // 网格左右缘恰好落在内容边界上，右侧不再多出一截留白。
    ("fragment", 155.0, 212.0),
    ("sleep", 360.0, 280.0),
    ("weather", 320.0, 340.0),
    ("stock", 250.0, 174.0),
    ("lyrics", 560.0, 150.0),
    // Clash 流量：与行情卡同宽，行高多留一点给阈值进度条。
    ("clash", 250.0, 174.0),
];

/// 正文最小字号（96dpi 逻辑像素）。
///
/// 参考 Windows 桌面图标的文件名（约 12px）：组件里的任何文字都必须**大于**
/// 它，否则在 100% 缩放的 27 寸屏上会明显看不清。build.rs 对五张生产卡片
/// 强制校验；新增/调整文案时不能低于此值。
pub const MIN_TEXT_SIZE: f32 = 13.0;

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

/// 一个静态矩形。`bg=false`（默认）是**前景墨迹**——分隔线、图表槽、
/// 量条/柱条轨道，文字必须与它保持距离（[`validate`] 断言）；
/// `bg=true` 是**背景容器**——卡片底、徽章底这类垫在文字下面的填充，
/// 文字落在它上面是合法的，不参与文字压线校验。
#[derive(Clone, Copy, Debug)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub bg: bool,
}

// ================================================================ 布局 DSL（构建期）

/// 布局容器（96dpi 逻辑像素）。
///
/// DSL 只做**构建期**的加减法：`Area` 切出子区域后交给 [`Builder`] 吸附设备
/// 像素，最终仍然只会落进静态表——运行时没有任何布局对象或布局递归。
///
/// 约定：`split` 系列里正数 = 固定尺寸，`<= 0` = 均分剩余空间；放不下会在
/// 构建期 panic（`cargo build` 直接失败，并指出是哪一段溢出了多少）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[allow(dead_code)] // DSL 只在构建期/测试里用，运行时不构造
impl Area {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Area { x, y, w, h }
    }

    /// 向内收缩（左/上/右/下），即卡片内边距。
    pub fn inset(self, l: f32, t: f32, r: f32, b: f32) -> Self {
        let (w, h) = (self.w - l - r, self.h - t - b);
        assert!(w > 0.0 && h > 0.0, "Area::inset 后尺寸非正：{w}×{h}");
        Area {
            x: self.x + l,
            y: self.y + t,
            w,
            h,
        }
    }

    /// 水平切分（HStack）：`widths` 里正数为固定宽，`<= 0` 均分剩余空间。
    pub fn hsplit(self, widths: &[f32], gap: f32) -> Vec<Area> {
        split_1d(self.x, self.w, widths, gap, "HStack")
            .into_iter()
            .map(|(x, w)| Area {
                x,
                y: self.y,
                w,
                h: self.h,
            })
            .collect()
    }

    /// 垂直切分（VStack）：`heights` 里正数为固定高，`<= 0` 均分剩余空间。
    pub fn vsplit(self, heights: &[f32], gap: f32) -> Vec<Area> {
        split_1d(self.y, self.h, heights, gap, "VStack")
            .into_iter()
            .map(|(y, h)| Area {
                x: self.x,
                y,
                w: self.w,
                h,
            })
            .collect()
    }

    /// 等分 n 条横带（HStack 简写）。
    pub fn hstripes(self, n: usize, gap: f32) -> Vec<Area> {
        self.hsplit(&vec![0.0; n.max(1)], gap)
    }

    /// 等分 n 条竖带（VStack 简写）。
    pub fn vstripes(self, n: usize, gap: f32) -> Vec<Area> {
        self.vsplit(&vec![0.0; n.max(1)], gap)
    }

    /// 等分网格（行优先）。列宽/行高相同，间距一致。
    pub fn grid(self, cols: usize, rows: usize, gap: f32) -> Vec<Area> {
        assert!(cols > 0 && rows > 0, "Grid 至少需要 1 行 1 列");
        let cw = (self.w - gap * (cols - 1) as f32) / cols as f32;
        let ch = (self.h - gap * (rows - 1) as f32) / rows as f32;
        assert!(
            cw > 0.0 && ch > 0.0,
            "Grid {cols}×{rows} 溢出容器 {:.1}×{:.1}（gap={gap}）",
            self.w,
            self.h
        );
        (0..rows)
            .flat_map(|r| {
                (0..cols).map(move |c| Area {
                    x: self.x + c as f32 * (cw + gap),
                    y: self.y + r as f32 * (ch + gap),
                    w: cw,
                    h: ch,
                })
            })
            .collect()
    }
}

/// 一维切分：返回每段的 (起点, 长度)。
fn split_1d(start: f32, total: f32, parts: &[f32], gap: f32, what: &str) -> Vec<(f32, f32)> {
    assert!(!parts.is_empty(), "{what} 至少要有一条");
    let gap_total = gap * (parts.len() - 1) as f32;
    let fixed: f32 = parts.iter().copied().filter(|v| *v > 0.0).sum();
    let fills = parts.iter().filter(|v| **v <= 0.0).count();
    let rest = total - gap_total - fixed;
    assert!(
        rest >= -0.05,
        "{what} 溢出容器：需要 {:.1}，可用 {:.1}",
        fixed + gap_total,
        total
    );
    let fill = if fills > 0 {
        rest.max(0.0) / fills as f32
    } else {
        0.0
    };
    let mut cursor = start;
    parts
        .iter()
        .map(|v| {
            let len = if *v > 0.0 { *v } else { fill };
            let at = cursor;
            cursor += len + gap;
            (at, len.max(0.0))
        })
        .collect()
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
        /// 三日预报：只存 1 行模板（日期/图标/短语/温度/概率），
        /// 运行时按列表行号重复。
        pub const ROW0: usize = 4;
        /// 信息格：湿度/雨量/风向/UV 共 4 对。
        pub const INFO0: usize = 9;
        pub const FOOTER: usize = 17;
        pub const N: usize = 18;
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
        /// 当前行 / 下一行。
        pub const LINE1: usize = 3;
        pub const LINE2: usize = 4;
        pub const N: usize = 5;
    }

    pub mod clash {
        pub const TITLE: usize = 0;
        pub const DAY: usize = 1;
        pub const TOTAL: usize = 2;
        pub const UP: usize = 3;
        pub const DOWN: usize = 4;
        pub const FOOT: usize = 5;
        pub const N: usize = 6;
    }
}

#[allow(dead_code)] // build.rs 的编译单元只用到部分序号
pub mod rects {
    pub mod weather {
        pub const SEP1: usize = 0;
        /// 预报行的概率量条轨道（行模板，只有 1 条）。
        pub const GAUGE0: usize = 1;
        pub const SEP2: usize = 2;
        pub const N: usize = 3;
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

    pub mod clash {
        /// 阈值进度条轨道（前景墨迹：文字不得压线）。
        pub const TRACK: usize = 0;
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
            bg: true, // clip 只是裁剪区，不是墨迹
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

    /// 静态矩形：四条边都吸附到设备像素（前景墨迹，禁文字压线）。
    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32) -> usize {
        self.rect_kind(x, y, w, h, false)
    }

    /// 背景容器矩形（文字可以落在它上面，如卡片底）。
    fn rect_bg(&mut self, x: f32, y: f32, w: f32, h: f32) -> usize {
        self.rect_kind(x, y, w, h, true)
    }

    fn rect_kind(&mut self, x: f32, y: f32, w: f32, h: f32, bg: bool) -> usize {
        let x0 = self.px(x);
        let y0 = self.px(y);
        let x1 = self.px(x + w);
        let y1 = self.px(y + h);
        self.rects.push(Rect {
            x: x0,
            y: y0,
            w: (x1 - x0).max(1.0 / self.scale),
            h: (y1 - y0).max(1.0 / self.scale),
            bg,
        });
        self.rects.len() - 1
    }

    /// 在容器内放文字：水平按 `align` 锚定，垂直居中。
    fn text_in(
        &mut self,
        a: Area,
        align: Align,
        label: &str,
        size: f32,
        bold: bool,
        sample: &str,
    ) -> usize {
        let lh = self.m.line_height(size, bold);
        let y = a.y + (a.h - lh).max(0.0) * 0.5;
        let anchor = match align {
            Align::Left => a.x,
            Align::Center => a.x + a.w * 0.5,
            Align::Right => a.x + a.w,
        };
        self.text(anchor, y, align, label, size, bold, sample)
    }

    /// 在容器内放**定宽列**文字（列表行用）：垂直居中 + 可选字符截断。
    fn text_fixed_in(
        &mut self,
        a: Area,
        align: Align,
        size: f32,
        bold: bool,
        sample: &str,
        clip: bool,
    ) -> usize {
        let lh = self.m.line_height(size, bold);
        let y = a.y + (a.h - lh).max(0.0) * 0.5;
        self.text_fixed(a.x, y, a.w, align, size, bold, sample, clip)
    }

    /// 在容器内注册静态矩形。
    fn rect_in(&mut self, a: Area) -> usize {
        self.rect_kind(a.x, a.y, a.w, a.h, false)
    }

    /// 在容器内注册**背景**矩形（卡片底等，允许文字落在上面）。
    fn rect_bg_in(&mut self, a: Area) -> usize {
        self.rect_kind(a.x, a.y, a.w, a.h, true)
    }

    /// `Repeat`：`row` 闭包只声明第 0 行模板（在给定 y 上），
    /// 闭包新增的全部文字/矩形槽位自动登记为一个动态列表。
    /// 行数由数据决定（≤ capacity），运行时只做 `y + i×pitch`。
    fn repeat<F>(&mut self, row_y: f32, pitch: f32, capacity: usize, clip: Rect, row: F) -> usize
    where
        F: FnOnce(&mut Self, f32),
    {
        let first_text = self.texts.len();
        let first_rect = self.rects.len();
        row(self, self.px(row_y));
        assert!(
            self.texts.len() > first_text,
            "{}: repeat 行模板没有任何文字槽",
            self.id
        );
        let text_count = self.texts.len() - first_text;
        let rect_count = self.rects.len() - first_rect;
        self.list(
            first_text, text_count, first_rect, rect_count, pitch, capacity, clip,
        )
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
        clash(scale, m),
    ]
}

// ---------------------------------------------------------------- 今日碎片

fn fragment(scale: f32, m: &dyn Metrics) -> BuiltCard {
    let (w, h) = (CARD_SIZES[0].1, CARD_SIZES[0].2);
    let mut b = Builder::new("fragment", w, h, scale, m);

    b.text(CARD_PAD, 14.0, Align::Left, "今日碎片", 13.0, true, "今日碎片");
    b.text(w - CARD_PAD, 14.0, Align::Right, "23:59", 13.0, false, "23:59");
    b.text(CARD_PAD, 36.0, Align::Left, "888 天", 13.0, false, "8888 天");
    b.text(
        CARD_PAD,
        178.0,
        Align::Left,
        "23:59起 23:59睡",
        13.0,
        false,
        "23:59起 23:59睡",
    );

    // 8 周 × 7 天热力网格：15px 格子 + 1px 间距。网格与标题 / 天数 / 页脚
    // 共享同一条左基线（CARD_PAD），不再单独水平居中，避免两条对齐线互相错位。
    let cell = b.px(15.0);
    let step = b.px(16.0);
    let grid_w = 7.0 * step + cell;
    let grid_h = 6.0 * step + cell;
    let x0 = b.px(CARD_PAD);
    let y0 = b.px(60.0);
    for col in 0..8 {
        for row in 0..7 {
            // 每个格子左上角都单独吸附到本档设备像素网格：否则浮点累加的
            // 列 / 行起点在 125% / 150% 下会亚像素错开，显得格子大小不一、
            // 横纵间距忽大忽小。
            let x = b.px(x0 + col as f32 * step);
            let y = b.px(y0 + row as f32 * step);
            b.points.push((x, y));
        }
    }
    b.cell_size = cell;
    b.keepouts.push(Rect {
        x: x0,
        y: y0,
        w: grid_w,
        h: grid_h,
        bg: false,
    });

    b.finish(slots::fragment::N)
}

// ---------------------------------------------------------------- 昨晚睡眠

fn sleep(scale: f32, m: &dyn Metrics) -> BuiltCard {
    let (w, h) = (CARD_SIZES[1].1, CARD_SIZES[1].2);
    let mut b = Builder::new("sleep", w, h, scale, m);

    b.text(18.0, 14.0, Align::Left, "昨晚睡眠", 13.0, true, "昨晚睡眠");
    b.text(
        342.0,
        14.0,
        Align::Right,
        "23:59 → 23:59",
        13.0,
        false,
        "23:59 → 23:59",
    );
    b.text(18.0, 34.0, Align::Left, "23h59分", 30.0, true, "23h59分");
    b.text(
        342.0,
        88.0,
        Align::Right,
        "2026-12-08",
        13.0,
        false,
        "2026-12-08",
    );
    b.text(18.0, 140.0, Align::Left, "23h59分", 13.0, true, "23h59分");
    b.text(124.0, 140.0, Align::Left, "23h59分", 13.0, true, "23h59分");
    b.text(230.0, 140.0, Align::Left, "23h59分", 13.0, true, "23h59分");
    b.text(18.0, 168.0, Align::Left, "近 3 晚", 13.0, false, "近 3 晚");

    // 近 3 晚：只放 1 行模板，运行时按列表行号重复。
    let row_y = 192.0;
    b.text(18.0, row_y, Align::Left, "12-08", 13.0, false, "12-08");
    b.text(166.0, row_y, Align::Left, "23h59分", 13.0, true, "23h59分");
    b.text(
        342.0,
        row_y,
        Align::Right,
        "23:59 → 23:59",
        13.0,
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
            bg: false,
        },
    );

    b.finish(slots::sleep::N)
}

// ---------------------------------------------------------------- 天气

fn weather(scale: f32, m: &dyn Metrics) -> BuiltCard {
    let (w, h) = (CARD_SIZES[2].1, CARD_SIZES[2].2);
    let mut b = Builder::new("weather", w, h, scale, m);

    const RIGHT: f32 = 304.0;
    const BODY: f32 = 14.0;

    // ---- 顶部：大图标 / 大温度 / 体感 / 天气短语 ----
    b.text(18.0, 14.0, Align::Left, "☀", 34.0, false, "☀");
    b.text(304.0, 14.0, Align::Right, "-40.0°C", 40.0, true, "-40.0°C");
    b.text(
        RIGHT,
        69.0,
        Align::Right,
        "体感 -40.0°",
        14.0,
        false,
        "体感 -40.0°",
    );
    b.text(
        160.0,
        91.0,
        Align::Center,
        "强雷暴伴冰雹",
        21.0,
        true,
        "强雷暴伴冰雹",
    );
    b.rect(16.0, 123.0, 288.0, 1.0); // SEP1

    // ---- 三日预报：日期 / 图标 / 短语 / 高低温 / 概率 ----
    // 不画表头（日期/天气/高低温/概率 本身就够直白），把空间让给字号。
    let row_y = 135.0;
    let pitch = 34.0;
    b.text(16.0, row_y, Align::Left, "12/08", BODY, false, "12/08");
    b.text(62.0, row_y + 1.0, Align::Left, "☀", 20.0, false, "☀");
    b.text(
        94.0,
        row_y,
        Align::Left,
        "强雷暴伴冰雹",
        BODY,
        false,
        "强雷暴伴冰雹",
    );
    b.text(188.0, row_y, Align::Left, "99.9/99.9", BODY, false, "99.9/99.9");
    b.text(RIGHT, row_y, Align::Right, "100%", BODY, false, "100%");
    b.list(
        slots::weather::ROW0,
        5,
        rects::weather::GAUGE0,
        1,
        pitch,
        3,
        Rect {
            x: 0.0,
            y: 129.0,
            w: 320.0,
            h: 106.0,
            bg: false,
        },
    );
    // 概率量条：32×4，紧跟在概率数字下方。
    b.rect(272.0, row_y + 22.0, 32.0, 4.0);
    b.rect(16.0, 239.0, 288.0, 1.0); // SEP2

    // ---- 信息格：湿度 / 风向 | 雨量 / UV（去掉日出日落，减少堆字）----
    let info_rows = [251.0f32, 281.0];
    let left = [
        ("湿度", "100%", "湿度", "100%"),
        ("风向", "西北风 999.9 km/h", "风向", "西北风 999.9 km/h"),
    ];
    for (i, (label, value, ls, vs)) in left.iter().enumerate() {
        let y = info_rows[i];
        b.text(70.0, y, Align::Right, label, BODY, false, ls);
        b.text(76.0, y, Align::Left, value, BODY, false, vs);
    }
    let right = [("雨量", "999.9 mm"), ("UV", "99.9")];
    for (i, (label, value)) in right.iter().enumerate() {
        let y = info_rows[i];
        b.text(214.0, y, Align::Right, label, BODY, false, label);
        b.text(220.0, y, Align::Left, value, BODY, false, value);
    }

    // ---- 页脚：位置 · 更新时间 ----
    b.text(
        160.0,
        306.0,
        Align::Center,
        "广州 · 黄埔区 · 开源大道东 · 23:59 更新",
        13.0,
        false,
        "广州 · 黄埔区 · 开源大道东 · 23:59 更新",
    );

    b.finish(slots::weather::N)
}

// ---------------------------------------------------------------- 行情

fn stock(scale: f32, m: &dyn Metrics) -> BuiltCard {
    let (w, h) = (CARD_SIZES[3].1, CARD_SIZES[3].2);
    let mut b = Builder::new("stock", w, h, scale, m);

    b.text(
        14.0,
        14.0,
        Align::Left,
        "贵州茅台  600519",
        14.0,
        true,
        "贵州茅台  600519",
    );
    b.text(236.0, 14.0, Align::Right, "已收盘", 13.0, false, "已收盘");
    b.text(
        14.0,
        34.0,
        Align::Left,
        "HK$ 9999.99",
        24.0,
        true,
        "HK$ 9999.99",
    );
    b.text(
        14.0,
        67.0,
        Align::Left,
        "+99.99   +99.99%",
        14.0,
        true,
        "+99.99   +99.99%",
    );
    b.text(
        14.0,
        119.0,
        Align::Left,
        "开 9999.99   高 9999.99   低 9999.99",
        13.0,
        false,
        "开 9999.99   高 9999.99   低 9999.99",
    );
    b.text(14.0, 138.0, Align::Left, "日K 120", 13.0, false, "日K 120");
    b.text(
        236.0,
        138.0,
        Align::Right,
        "99分钟前刷新",
        13.0,
        false,
        "99分钟前刷新",
    );

    b.rect(14.0, 89.0, 222.0, 28.0);

    b.finish(slots::stock::N)
}

// ---------------------------------------------------------------- 未来插件：系统监控（任务管理器式动态表）

/// SystemDash 的 GlassDeck 版布局蓝图（0..1.0 设计稿）。
///
/// 900×1140：顶部工具栏 + 4 张 430×120 折线卡 + 24 行动态进程表。
/// 这张图完全用布局 DSL 写：工具栏是 `HStack`，折线卡是 `VStack × HStack`，
/// 进程表是 `HStack` 列 + `Repeat` 行模板（`capacity=24`、`pitch=18`）。
/// 运行时按排名取前 N 行、行号×18 平移即可；列宽固定 + `max_chars`
/// 截断，进程名再长也不会串列。
pub fn sysdash_plan(scale: f32, m: &dyn Metrics) -> BuiltCard {
    let (w, h) = (900.0, 1140.0);
    let mut b = Builder::new("sysdash", w, h, scale, m);

    // ---- 顶部工具栏：HStack 自动排 9 个按钮 ----
    let bar = Area::new(14.0, 14.0, 872.0, 24.0).hsplit(
        &[300.0, 46.0, 46.0, 46.0, 46.0, 46.0, 46.0, 46.0, 46.0, 46.0],
        6.0,
    );
    b.text_in(bar[0], Align::Left, "● 系统监控", 12.0, true, "● 系统监控");
    for (cell, label) in bar[1..].iter().zip([
        "1s",
        "2s",
        "5s",
        "排序·CPU",
        "窗口",
        "15s",
        "30s",
        "60s",
        "刷新",
    ]) {
        b.text_in(*cell, Align::Center, label, 9.0, false, label);
    }
    b.text(
        886.0,
        42.0,
        Align::Right,
        "每 2s 刷新 · 24 个进程 · CPU 排序",
        9.0,
        false,
        "每 2s 刷新 · 24 个进程 · CPU 排序",
    );
    b.text_in(
        Area::new(14.0, 68.0, 200.0, 18.0),
        Align::Left,
        "进程",
        12.0,
        true,
        "进程",
    );

    // ---- 4 张折线卡：VStack 两行 × HStack 两列 ----
    let metrics = [
        ("处理器", "99.9%"),
        ("内存", "99.9%"),
        ("磁盘", "999 MB/s"),
        ("网络", "999 Mb/s"),
    ];
    let mut cells = Vec::new();
    for row in Area::new(14.0, 96.0, 872.0, 248.0).vsplit(&[120.0, 120.0], 8.0) {
        cells.extend(row.hsplit(&[430.0, 430.0], 12.0));
    }
    for (cell, m) in cells.iter().zip(metrics.iter()) {
        let (label, value) = *m;
        b.rect_bg_in(*cell); // 卡底（背景容器，文字落在上面合法）
        // 图表槽下方留 22px 给时间轴标签；标签行与图表槽分离，不压线。
        let chart = cell.inset(10.0, 40.0, 10.0, 22.0);
        b.rect_in(chart); // 图表槽
        for k in 1..4 {
            b.rect(chart.x, chart.y + chart.h * k as f32 / 4.0, chart.w, 1.0);
        }
        let head = Area::new(cell.x + 10.0, cell.y + 6.0, 410.0, 16.0).hsplit(&[200.0, 210.0], 0.0);
        b.text_in(head[0], Align::Left, label, 10.0, true, label);
        b.text_in(head[1], Align::Right, value, 10.0, false, value);
        b.text_in(
            Area::new(chart.x + 3.0, cell.y + 24.0, 60.0, 12.0),
            Align::Left,
            "100%",
            8.0,
            false,
            "100%",
        );
        b.text_in(
            Area::new(cell.x + 13.0, cell.y + 100.0, 90.0, 14.0),
            Align::Left,
            "-30s",
            8.0,
            false,
            "-30s",
        );
        b.text_in(
            Area::new(cell.x + 300.0, cell.y + 100.0, 120.0, 14.0),
            Align::Right,
            "现在",
            8.0,
            false,
            "现在",
        );
    }

    // ---- 进程表：HStack 列 + Repeat 行模板 ----
    const COL_W: [f32; 6] = [250.0, 90.0, 90.0, 90.0, 100.0, 202.0];
    let heads = Area::new(14.0, 590.0, 872.0, 12.0).hsplit(&COL_W, 10.0);
    for (cell, label) in heads
        .iter()
        .zip(["名称", "CPU", "内存", "GPU", "IO", "说明"])
    {
        b.text_in(*cell, Align::Left, label, 8.0, false, label);
    }
    let row = Area::new(14.0, 612.0, 872.0, 18.0);
    let samples = ["进程名", "99.9%", "999 MB", "99.9%", "999 MB/s", "浏览器"];
    b.repeat(
        612.0,
        18.0,
        24,
        Rect {
            x: 0.0,
            y: 606.0,
            w: 900.0,
            h: 470.0, // 预留 125%/150% 档位 pitch 吸附后的累计增量
            bg: false,
        },
        |b, y| {
            let cells = (Area { y, ..row }).hsplit(&COL_W, 10.0);
            for (cell, sample) in cells.iter().zip(samples) {
                b.text_fixed_in(*cell, Align::Left, 9.0, false, sample, true);
            }
            // 不放整行背景矩形：文字压矩形是 validate 明令禁止的压线形态。
        },
    );
    b.text_in(
        Area::new(14.0, 1086.0, 500.0, 14.0),
        Align::Left,
        "24 个进程 · 按 CPU 使用率排序",
        9.0,
        false,
        "24 个进程 · 按 CPU 使用率排序",
    );

    b.finish(45)
}

// ---------------------------------------------------------------- 未来插件：桌面歌词

/// MusicLyrics 的布局蓝图：560×150，封面 + 歌名/歌手/时间 + 进度条 + 三行歌词。
/// 歌词是长文本，槽位用定宽 + `max_chars` 截断（运行时零测量）。
fn lyrics(scale: f32, m: &dyn Metrics) -> BuiltCard {
    let (w, h) = (CARD_SIZES[4].1, CARD_SIZES[4].2);
    let mut b = Builder::new("lyrics", w, h, scale, m);

    b.rect(16.0, 14.0, 60.0, 60.0); // 封面（进度条在文本列，不再横穿封面）
    b.text_fixed(88.0, 14.0, 340.0, Align::Left, 15.0, true, "歌名", true);
    b.text_fixed(88.0, 36.0, 340.0, Align::Left, 13.0, false, "歌手", true);
    b.text_fixed(
        436.0,
        36.0,
        108.0,
        Align::Right,
        13.0,
        false,
        "3:45 / 4:20",
        false,
    );
    b.rect(88.0, 58.0, 456.0, 2.0); // 进度轨道（右对齐文本列，避开封面里的均衡器条）
    b.text_fixed(
        16.0,
        76.0,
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
        13.0,
        false,
        "下一行歌词同样可能很长很长很长",
        true,
    );

    b.finish(slots::lyrics::N)
}

// ---------------------------------------------------------------- Clash 流量

/// 「Clash 流量」卡：今日累计上行 / 下行 + 阈值进度条。
///
/// 数据由宿主（vigorhub）的 `clash` 模块采集并累计后写快照文件，本卡只渲染；
/// 采集口径见宿主侧实现（纯 Rust，不依赖 node / python 运行时）。
fn clash(scale: f32, m: &dyn Metrics) -> BuiltCard {
    let (w, h) = (CARD_SIZES[5].1, CARD_SIZES[5].2);
    let mut b = Builder::new("clash", w, h, scale, m);

    b.text(14.0, 14.0, Align::Left, "Clash 流量", 13.0, true, "Clash 流量");
    b.text(236.0, 14.0, Align::Right, "今日", 13.0, false, "今日");
    b.text(
        14.0,
        36.0,
        Align::Left,
        "888.88 GB",
        24.0,
        true,
        "888.88 GB",
    );
    b.text(14.0, 76.0, Align::Left, "上行 888.88 GB", 13.0, false, "上行 888.88 GB");
    b.text(14.0, 96.0, Align::Left, "下行 888.88 GB", 13.0, false, "下行 888.88 GB");
    // 阈值进度条轨道（前景墨迹：文字不得压线）。
    b.rect(14.0, 118.0, 222.0, 8.0);
    b.text(
        14.0,
        132.0,
        Align::Left,
        "已用 100% · 阈值 888.88 GB",
        13.0,
        false,
        "已用 100% · 阈值 888.88 GB",
    );

    b.finish(slots::clash::N)
}

// ================================================================ 构建期校验

/// 校验一张卡：越界、贴边（CARD_PAD）、文字槽位互相重叠、文字压矩形
/// （分隔线/图表槽/量条轨道）、文字侵入 keepout、网格越界/重叠。
/// 返回全部问题描述；空 = 通过（build.rs 在非空时让构建失败）。
pub fn validate(c: &BuiltCard) -> Vec<String> {
    let mut errs = Vec::new();
    let eps = 0.05;
    // 有效阈值 = CARD_PAD - 1：右/居中槽位的框宽含 +0.5px 安全边、x 再经
    // 设备像素吸附，框边界最多比锚点超出 ~1px；真实墨迹只会更靠内。
    let pad = CARD_PAD - 1.0;

    // 内容一律收在 [CARD_PAD, 边长-CARD_PAD] 里（列表 clip 除外）。
    for (i, t) in c.texts.iter().enumerate() {
        if t.x < pad || t.y < pad || t.x + t.w > c.w - pad || t.y + t.h > c.h - pad {
            errs.push(format!(
                "{}: text#{i} violates CARD_PAD {pad:.0}: x={:.2} y={:.2} w={:.2} h={:.2} (card {}x{})",
                c.id, t.x, t.y, t.w, t.h, c.w, c.h
            ));
        }
    }
    for (k, r) in c.rects.iter().enumerate() {
        if r.x < pad || r.y < pad || r.x + r.w > c.w - pad || r.y + r.h > c.h - pad {
            errs.push(format!(
                "{}: rect#{k} violates CARD_PAD {pad:.0}: ({:.1},{:.1} {:.1}x{:.1}) (card {}x{})",
                c.id, r.x, r.y, r.w, r.h, c.w, c.h
            ));
        }
    }
    if c.cell_size > 0.0 {
        for (i, &(x, y)) in c.points.iter().enumerate() {
            if x < pad || y < pad || x + c.cell_size > c.w - pad || y + c.cell_size > c.h - pad {
                errs.push(format!(
                    "{}: cell#{i} violates CARD_PAD {pad:.0} at ({:.1},{:.1}) size {:.1}",
                    c.id, x, y, c.cell_size
                ));
            }
        }
    }

    // 文字（含列表行模板）不得压在**前景**矩形墨迹上：分隔线、图表槽、
    // 量条轨道都是会真实着色的元素，压线即视觉重叠。背景容器（卡片底）
    // 上落文字是合法形态，跳过。
    for (i, t) in c.texts.iter().enumerate() {
        for (k, r) in c.rects.iter().enumerate() {
            if r.bg {
                continue;
            }
            if overlaps((t.x, t.y, t.w, t.h), (r.x, r.y, r.w, r.h)) {
                errs.push(format!(
                    "{}: text#{i} ({:.1},{:.1} {:.1}x{:.1}) overlaps rect#{k} ({:.1},{:.1} {:.1}x{:.1})",
                    c.id, t.x, t.y, t.w, t.h, r.x, r.y, r.w, r.h
                ));
            }
        }
    }

    for (i, t) in c.texts.iter().enumerate() {
        if t.w <= 0.0 || t.h <= 0.0 {
            errs.push(format!(
                "{}: text#{i} has non-positive size {:.2}x{:.2}",
                c.id, t.w, t.h
            ));
        }
        if t.max_chars > 0 && t.max_chars as f32 * t.size > t.w + eps {
            errs.push(format!(
                "{}: text#{i} max_chars={} × {:.1}px exceeds slot width {:.1}px",
                c.id, t.max_chars, t.size, t.w
            ));
        }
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
        if list.pitch <= 0.0 || clip.w <= 0.0 || clip.h <= 0.0 {
            errs.push(format!(
                "{}: list#{li} has non-positive pitch/clip ({:.1}, clip {:.1}x{:.1})",
                c.id, list.pitch, clip.w, clip.h
            ));
            continue;
        }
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

/// 可读性校验：生产卡片的任何文字字号不得低于 [`MIN_TEXT_SIZE`]。
///
/// 与几何 `validate` 分开：`sysdash_plan` 这类未上线的实验蓝图仍允许更密
/// 的小字，只有真正渲染到桌面的五张卡必须通过。build.rs 对每张生产卡调用。
pub fn validate_readability(c: &BuiltCard) -> Vec<String> {
    let mut errs = Vec::new();
    for (i, t) in c.texts.iter().enumerate() {
        if t.size < MIN_TEXT_SIZE {
            errs.push(format!(
                "{}: text#{i} size {:.1}px < MIN_TEXT_SIZE {:.1}px",
                c.id, t.size, MIN_TEXT_SIZE
            ));
        }
    }
    errs
}

pub(crate) fn overlaps(a: (f32, f32, f32, f32), b: (f32, f32, f32, f32)) -> bool {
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
            // 网格左右缘落在内容边界上：左缘 = CARD_PAD，右缘 = 卡片宽 - CARD_PAD
            // （右上角「23:59」的右锚点也在这里）。设备像素吸附最多带来 1px 偏差。
            let tol = 1.0 / scale + 0.5;
            assert!((grid.x - CARD_PAD).abs() <= tol, "grid left drift: {}", grid.x);
            assert!(
                (grid.x + grid.w - (card.w - CARD_PAD)).abs() <= tol,
                "grid right drift: {} vs {}",
                grid.x + grid.w,
                card.w - CARD_PAD
            );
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
                slots::weather::ROW0 + 4,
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
    fn production_cards_meet_min_text_size() {
        let m = metrics();
        for &scale in &SCALES {
            for card in cards(scale, &m) {
                let errs = validate_readability(&card);
                assert!(errs.is_empty(), "{errs:#?}");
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
    fn area_hsplit_fills_remaining_space() {
        let parts = Area::new(10.0, 20.0, 300.0, 40.0).hsplit(&[80.0, 0.0, 0.0], 10.0);
        assert_eq!(parts.len(), 3);
        assert_eq!(
            parts[0],
            Area {
                x: 10.0,
                y: 20.0,
                w: 80.0,
                h: 40.0
            }
        );
        // 剩余 300 − 80 − 2×10 = 200 → 每份 100
        assert!((parts[1].w - 100.0).abs() < 1e-4);
        // 末段右边界必须精确贴住容器右边界
        assert!((parts[2].x + parts[2].w - 310.0).abs() < 1e-4);
    }

    #[test]
    fn area_vsplit_and_inset() {
        let parts = Area::new(0.0, 0.0, 200.0, 100.0).vsplit(&[30.0, 0.0], 10.0);
        assert!((parts[1].y - 40.0).abs() < 1e-4);
        assert!((parts[1].h - 60.0).abs() < 1e-4);
        let inner = Area::new(10.0, 10.0, 100.0, 50.0).inset(5.0, 6.0, 7.0, 8.0);
        assert_eq!(
            inner,
            Area {
                x: 15.0,
                y: 16.0,
                w: 88.0,
                h: 36.0
            }
        );
    }

    #[test]
    fn area_grid_is_bounded_and_non_overlapping() {
        let cells = Area::new(5.0, 7.0, 300.0, 200.0).grid(3, 2, 10.0);
        assert_eq!(cells.len(), 6);
        for c in &cells {
            assert!(c.x >= 5.0 - 1e-4 && c.y >= 7.0 - 1e-4);
            assert!(c.x + c.w <= 305.0 + 1e-4 && c.y + c.h <= 207.0 + 1e-4);
            assert!(c.w > 0.0 && c.h > 0.0);
        }
        for i in 0..cells.len() {
            for j in (i + 1)..cells.len() {
                let (a, b) = (cells[i], cells[j]);
                assert!(
                    !overlaps((a.x, a.y, a.w, a.h), (b.x, b.y, b.w, b.h)),
                    "cell#{i} overlaps cell#{j}"
                );
            }
        }
    }

    #[test]
    #[should_panic(expected = "溢出容器")]
    fn area_split_overflow_fails_build() {
        // 60 + 60 + 10 = 130 > 100：构建期必须直接失败，而不是画出界。
        let _ = Area::new(0.0, 0.0, 100.0, 10.0).hsplit(&[60.0, 60.0], 10.0);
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
