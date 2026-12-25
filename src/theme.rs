//! 样式层：全部颜色 / 圆角 / 字体常量与通用卡片外观原语。
//!
//! 皮肤绘制函数只允许引用这里的**语义命名**常量，不允许内联 magic color；
//! 想整体换肤（浅色 / 更高对比度…）时改这里或另起一套常量即可，
//! 皮肤代码不动。几何常量（格子间距、条形宽等）属于各皮肤自己的文件。

use super::canvas::Canvas;

// ================================================================ 卡片外观

/// 卡片背景（预乘 alpha 的深色玻璃）与描边。
/// alpha 提到 118：再低会把木纹壁纸的杂色透上来，卡片发灰发脏、热力格与文字
/// 边界糊在一起；提上来后深色玻璃更成块，格子与文字的边缘才压得住。
pub const CARD_BG: [u8; 4] = [18, 28, 44, 118];
pub const CARD_BORDER: [u8; 4] = [255, 255, 255, 54];
/// 卡片圆角（96dpi 逻辑像素）。platform 层的命中测试也按它裁圆角。
pub const CARD_RADIUS: f32 = 12.0;

// ================================================================ 文本

/// 标题 / 大号数字。
pub const TEXT_BRIGHT: [u8; 4] = [244, 248, 255, 255];
/// 正文 / 次要信息。
pub const TEXT_BODY: [u8; 4] = [196, 210, 228, 255];
/// 弱化的注释性小字。
pub const TEXT_DIM: [u8; 4] = [158, 175, 198, 255];

// ================================================================ 数据配色

/// 热力 6 级蓝（对齐手机「今日碎片」点阵配色 / 原皮肤 HEAT_RGB）。
pub const HEAT_COLORS: [[u8; 4]; 6] = [
    [35, 48, 68, 130],
    [45, 80, 128, 190],
    [60, 120, 190, 215],
    [85, 160, 225, 235],
    [120, 195, 245, 250],
    [160, 220, 255, 255],
];

/// 睡眠分期条配色（深睡=电光蓝 / 浅睡=紫 / REM=薄荷青）。
pub const STAGE_DEEP: [u8; 4] = [91, 140, 255, 255];
pub const STAGE_LIGHT: [u8; 4] = [167, 139, 250, 255];
pub const STAGE_REM: [u8; 4] = [57, 214, 176, 255];

/// 行情涨跌配色（中国习惯：**涨红跌绿**，与欧美相反）。
// ---- Rainmeter 皮肤同款调色（stock.rs / weather.rs 按 ini 抄的取色）----

/// 天气图标 / 模式标签的粉色（ini: Pink=255,168,196）。
pub const RAIN_PINK: [u8; 4] = [255, 168, 196, 255];
/// 大号温度 / 概率的蓝色（ini: Blue=126,203,255）。
pub const RAIN_BLUE: [u8; 4] = [126, 203, 255, 255];
/// 正文白（ini: White=232,240,250）。
pub const RAIN_WHITE: [u8; 4] = [232, 240, 250, 255];
/// 天气短语（ini: Red=255,240,240）。
pub const RAIN_RED: [u8; 4] = [255, 240, 240, 255];
/// 次要文字（ini: Dim=198,214,234）。
pub const RAIN_DIM: [u8; 4] = [198, 214, 234, 255];
/// 分隔线（ini: Sep=255,255,255,45）。
pub const RAIN_SEP: [u8; 4] = [255, 255, 255, 45];
/// 行情涨 / 跌 / 平（ini: UpColor / DownColor / FlatColor）。
pub const STOCK_UP: [u8; 4] = [255, 100, 115, 255];
pub const STOCK_DOWN: [u8; 4] = [45, 215, 160, 255];
pub const STOCK_FLAT: [u8; 4] = [210, 220, 235, 255];
/// 行情卡玻璃底 / 描边（ini: CardFill=246,250,255,42 / CardStroke=255,255,255,110）。
pub const STOCK_CARD_BG: [u8; 4] = [246, 250, 255, 42];
pub const STOCK_CARD_BORDER: [u8; 4] = [255, 255, 255, 110];
/// 天气卡底 / 描边（ini: CardFill=12,18,28,0——透明，靠 FrostedGlass 亚克力；
/// layered 模式没有系统模糊，alpha 提到 ~110 保证文字可读）。
pub const WX_CARD_BG: [u8; 4] = [12, 18, 28, 110];
pub const WX_CARD_BORDER: [u8; 4] = [255, 255, 255, 70];
/// 歌词卡：深色玻璃底 / 蓝色强调 / 当前行粉色。
pub const LYRICS_CARD_BG: [u8; 4] = [14, 20, 34, 130];
pub const LYRICS_CARD_BORDER: [u8; 4] = [255, 255, 255, 64];
pub const LYRICS_ACCENT: [u8; 4] = [126, 203, 255, 255];
pub const LYRICS_ACTIVE: [u8; 4] = [255, 168, 196, 255];

// ---- Clash 流量卡 ----

/// 上行数值（蓝）。
pub const CLASH_UP: [u8; 4] = [126, 203, 255, 255];
/// 下行数值（薄荷青）。
pub const CLASH_DOWN: [u8; 4] = [57, 214, 176, 255];
/// 阈值进度条填充（未超阈值）。
pub const CLASH_BAR: [u8; 4] = [126, 203, 255, 255];
/// 超过阈值：进度条与页脚转告警色（粉）。
pub const CLASH_ALERT: [u8; 4] = [255, 168, 196, 255];

// ================================================================ 字体

/// 皮肤统一字体（与原皮肤 FontFace 相同）。
///
/// 2026-12-07 起运行时不再用 DirectWrite 画字：字形由构建期工具
/// `gen_glyph_atlas` 用同名字体栅格化进图集（`assets/glyph_atlas.bin`）。
/// 这里保留常量作为字体名的唯一说明；改字体需同步改生成器里的 `FONT_FAMILY`
/// 并重跑 `cargo run --release --bin gen_glyph_atlas`。
#[allow(dead_code)]
pub const FONT_FAMILY: &str = "Microsoft YaHei UI";

// ================================================================ 外观原语

/// 卡片通用外观：玻璃底 + 描边。每块皮肤绘制的第一步调用它，
/// 之后只画自己的内容。
pub fn card_chrome(f: &mut dyn Canvas, w: f32, h: f32) {
    f.fill_rounded(0.0, 0.0, w, h, CARD_RADIUS, CARD_BG);
    f.stroke_rounded(0.5, 0.5, w - 1.0, h - 1.0, CARD_RADIUS, CARD_BORDER, 1.0);
}
